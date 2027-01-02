//! Worker-only delivery planning and original-media project closure. No JS,
//! codec or filesystem work belongs on the UI thread.
#[cfg(target_os = "linux")]
pub mod openh264;

use crate::LockShared;
use pm_kernel::Snapshot;
use pm_promedia::export_panel::{Codec, Format, Options};
use pm_protocol::{
    color::{OutputColor, Precision},
    common::{FrameRate, Size, TickRange, Ticks},
    priority::{AlphaOutput, ExportFormat, ExportSettings, QualityTier},
    validate::Validate,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// Kernel model numbers are f64; accept exactly integral dimensions without
/// rounding or truncating authored values during a settings round trip.
pub fn options(value: &Value) -> Result<Options, String> {
    let mut value = value.clone();
    for field in ["width", "height"] {
        if let Some(n) = value[field].as_f64()
            && n.is_finite()
            && n.fract() == 0.
            && n >= 0.
            && n <= u32::MAX as f64
        {
            value[field] = json!(n as u32);
        }
    }
    let options: Options = serde_json::from_value(value).map_err(|e| e.to_string())?;
    options.validate()?;
    Ok(options)
}

/// An agent's export as the Export sheet's options: the sheet's defaults with
/// what the agent asked (under the sheet's own names) laid over them, checked
/// as a person's export is. Captions burn in unless the agent says otherwise:
/// the file shows what the viewer shows (w243: a reel exported without
/// `captionsBurn` came out with no captions at all).
pub fn agent_options(asked: &serde_json::Map<String, Value>) -> Result<Options, String> {
    let mut sheet = json!({
        "scale": 1,
        "quality": "high",
        "captionsBurn": true,
        "captionsSidecar": "none",
    });
    for (key, value) in asked {
        sheet[key] = value.clone();
    }
    options(&sheet)
}
/// How the summary introduces the time 3D takes.
pub const ESTIMATE: &str = "3D render: ";
/// The saved policy for both the sheet's controls and its estimate.
fn studio_quality(comp: &pm_model::Node) -> Option<Value> {
    // Only the 3D layers' roles and the saved quality are read: the whole
    // composition as JSON (a real project's media included) took seconds of
    // every export's start.
    let Some(pm_model::NodeKind::Array(layers)) = comp.get("layers").map(pm_model::Node::kind)
    else {
        return None;
    };
    let roles: Vec<Value> = layers
        .iter()
        .filter_map(|layer| match layer.get("d")?.get("definition")?.kind() {
            pm_model::NodeKind::String(s) => s.as_str().map(str::to_owned),
            _ => None,
        })
        .filter(|d| {
            [
                pm_scene3d::schema::OBJECT,
                pm_scene3d::schema::LIGHT,
                pm_scene3d::schema::CAMERA,
            ]
            .contains(&d.as_str())
        })
        .map(|definition| json!({"d": {"definition": definition}}))
        .collect();
    if roles.is_empty() {
        return None;
    }
    let mut summary = json!({ "layers": roles });
    if let Some(quality) = comp.get("studioQuality") {
        summary["studioQuality"] = crate::data::wire(&quality.to_value());
    }
    pm_panel_studio3d::properties::export_quality(&summary)
}
fn studio_estimate(policy: &Value, options: &Options, frames: u64, width: f64, height: f64) -> String {
    let override_quality = high(options).then(pm_scene3d::quality::high);
    let policy = override_quality.as_ref().unwrap_or(policy);
    let scale = studio_scale(options);
    let per = pm_panel_studio3d::properties::estimate_seconds_per_frame(policy, width * scale, height * scale);
    format!("{ESTIMATE}{}", pm_panel_studio3d::properties::about(per * frames as f64))
}
/// The size the estimate and the viewer measure the scene at.
pub(crate) fn studio_scale(options: &Options) -> f64 {
    if options.opaque.get("studioReducedSize").and_then(Value::as_bool) == Some(true) {
        0.75
    } else {
        1.
    }
}
/// Whether these options ask for High 3D quality.
pub(crate) fn high(options: &pm_promedia::export_panel::Options) -> bool {
    options.opaque.get("studioRender").and_then(Value::as_str) == Some("high")
}
/// The measured Studio estimate (the viewer's `studioExportEstimate`) for
/// this export, in the sheet's words: "3D render: about 2–3 min" when it's
/// ready for this size and length, "3D render: measuring…" while it runs.
/// `None` when there's nothing measured for this export (the sheet keeps the
/// rough figure).
pub fn measured_estimate_scaled(
    state: &Value,
    width: u32,
    height: u32,
    frames: u64,
    render_scale:f64,
    high: bool,
) -> Option<String> {
    match state["status"].as_str()? {
        "queued" | "measuring" => Some(format!("{ESTIMATE}measuring…")),
        "ready" => {
            let e = &state["estimate"];
            // A measurement of another size or length: this one is coming.
            if e["width"].as_u64() != Some(width as u64)
                || e["height"].as_u64() != Some(height as u64)
                || e["frames"].as_u64() != Some(frames)
                || (e["renderScale"].as_f64().unwrap_or(1.)-render_scale).abs()>1e-6
                || e["high"].as_bool().unwrap_or(false) != high
            {
                return Some(format!("{ESTIMATE}measuring…"));
            }
            let row = &e["render"];
            let lo = row["totalMs"]["min"].as_f64()? / 1000.;
            let hi = row["totalMs"]["max"].as_f64()? / 1000.;
            let about = |s: f64| pm_panel_studio3d::properties::about(s);
            // A number keeps its unit on one line (no-break space).
            let keep = |t: String| t.replace(' ', "\u{a0}");
            // Ends that round to the same words are one figure, not "2–2 min".
            Some(if (hi - lo) / hi.max(1.) < 0.25 || about(lo) == about(hi) {
                let a = about((lo + hi) / 2.);
                let rest = a.trim_start_matches("about ");
                format!("{ESTIMATE}about {}", keep(rest.to_owned()))
            } else {
                // A range already says "about": "11–63 min", "38 min–3.2 h".
                let (a, b) = (about(lo), about(hi));
                let (a, b) = (a.trim_start_matches("about "), b.trim_start_matches("about "));
                let unit = |t: &str| t.rsplit(' ').next().unwrap_or("").to_owned();
                let n = |t: &str| t.split(' ').next().unwrap_or("").to_owned();
                if unit(a) == unit(b) {
                    format!("{ESTIMATE}{}–{}", n(a), keep(b.to_owned()))
                } else {
                    format!("{ESTIMATE}{}–{}", keep(a.to_owned()), keep(b.to_owned()))
                }
            })
        }
        _ => None,
    }
}
pub struct Plan {
    pub settings: Option<ExportSettings>,
    pub frames: u64,
    pub summary: String,
    /// What the file will be, under the summary (v1's): a video's rough
    /// size and data rate, a PNG's count, what a project file holds.
    pub note: String,
    pub captions: usize,
    pub has_audio: bool,
    pub(crate) studio: Option<Value>,
}
fn video_size(mbps: f64, seconds: f64, codec: &str) -> String {
    let mb = (mbps * seconds / 8. * 10.).round() / 10.;
    format!("≈ {mb} MB · {mbps} Mbps {codec}")
}

#[cfg(target_os = "linux")]
pub(crate) fn processor_note(settings: &ExportSettings) -> String {
    // To keep every 4K frame, OpenH264 can overshoot low targets several
    // times over. A size calculated from the target would be misleading.
    if matches!(settings.quality, QualityTier::Draft | QualityTier::Social)
        && u64::from(settings.size.width) * u64::from(settings.size.height) >= 3840 * 2160
    {
        return "4K files can be much larger than the target size on the processor.".into();
    }
    let span = settings.range.end.get() - settings.range.start.get();
    video_size(
        pm_export::movie::openh264_mbps(settings.quality).into(),
        pm_time::seconds_from_ticks(span),
        "H.264",
    )
}

/// v1's line under the summary: a video's rough size at its data rate, how
/// many PNG files; ProRes says nothing (its profile row does).
fn note(options: &Options, seconds: f64, frames: u64) -> String {
    let transparent = if options.alpha { " · transparent" } else { "" };
    let mbps = match options.quality.as_str() {
        "draft" => 4.,
        "social" => 8.,
        "max" => 40.,
        _ => 16.,
    };
    let size = |codec: &str| video_size(mbps, seconds, codec);
    match options.format {
        Format::Mp4 => size(
            if options.codec == pm_promedia::export_panel::Codec::Hevc
                || options.dynamic_range != pm_promedia::export_panel::DynamicRange::Sdr
            {
                "HEVC"
            } else {
                "H.264"
            },
        ),
        Format::Webm => size("VP9"),
        Format::Png => format!(
            "{frames} PNG file{}{transparent}",
            if frames == 1 { "" } else { "s" }
        ),
        Format::Still => format!("Single PNG{transparent}"),
        Format::Prores | Format::Json => String::new(),
    }
}
fn number(node: &pm_model::Node, key: &str) -> Result<f64, String> {
    node.get(key)
        .and_then(|n| match n.kind() {
            pm_model::NodeKind::Number(n) => Some(*n),
            _ => None,
        })
        .filter(|n| n.is_finite())
        .ok_or_else(|| format!("Missing composition {key}"))
}
/// Uses the engine's exact half-up frame-count rule on rational ticks. A work
/// range that is absent/malformed never silently becomes the whole composition.
pub fn plan(snapshot: &Snapshot, options: &Options, time: f64) -> Result<Plan, String> {
    plan_for_sheet(snapshot, options, time, true)
}
pub(crate) fn plan_for_sheet(
    snapshot: &Snapshot,
    options: &Options,
    time: f64,
    draws_3d: bool,
) -> Result<Plan, String> {
    options.validate()?;
    let root = snapshot.root().ok_or("Project closed")?;
    let comp = pm_kernel::model::comp_node(root, snapshot.open_comp().as_deref())
        .ok_or("Composition closed")?;
    let duration = number(comp, "dur")?;
    let layers = pm_kernel::model::list_layers(root, snapshot.open_comp().as_deref());
    let captions = layers.iter().filter(|l| l.kind == "captions").count();
    let has_audio = layers
        .iter()
        .any(|l| matches!(l.kind.as_str(), "audio" | "video" | "precomp"));
    let studio = if draws_3d { studio_quality(comp) } else { None };
    if options.format == Format::Json {
        let name = root
            .get("name")
            .map(|n| n.to_value())
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        return Ok(Plan {
            settings: None,
            frames: 0,
            summary: format!("{name}.pmv"),
            note: "Packs the composition and its media into one .pmv file".into(),
            captions,
            has_audio,
            studio,
        });
    }
    let fps = if options.format == Format::Still {
        number(comp, "fps")?
    } else {
        options.fps
    };
    let rate = pm_time::rate_from_document(None, fps)
        .map_err(|e| e.to_string())?
        .rate;
    let (from, to) = if options.format == Format::Still {
        if !time.is_finite() || time < 0. || time > duration {
            return Err("Playhead is outside the composition".into());
        }
        (time, time + rate.den() as f64 / rate.num() as f64)
    } else if options.range == "work" {
        let work = comp
            .get("work")
            .map(|n| n.to_value())
            .ok_or("Work area is not set")?;
        let a = work
            .as_array()
            .filter(|a| a.len() == 2)
            .ok_or("Invalid work area")?;
        (
            a[0].as_f64().ok_or("Invalid work area start")?,
            a[1].as_f64().ok_or("Invalid work area end")?,
        )
    } else {
        (0., duration)
    };
    if !from.is_finite()
        || !to.is_finite()
        || from < 0.
        || to <= from
        || (options.format != Format::Still && to > duration)
    {
        return Err("Invalid export range".into());
    }
    let start = pm_time::ticks_from_seconds(from).map_err(|e| e.to_string())?;
    let end = pm_time::ticks_from_seconds(to).map_err(|e| e.to_string())?;
    let unit = i128::from(rate.den()) * i128::from(pm_time::TICKS_PER_SECOND);
    let span = i128::from(end) - i128::from(start);
    let frames = if options.format == Format::Still {
        1
    } else {
        u64::try_from(((2 * span * i128::from(rate.num()) + unit) / (2 * unit)).max(1))
            .map_err(|_| "Frame count overflow")?
    };
    let (width, height) = match &options.scale {
        pm_promedia::export_panel::Scale::Preset(scale) => (
            (number(comp, "w")? * *scale).round(),
            (number(comp, "h")? * *scale).round(),
        ),
        pm_promedia::export_panel::Scale::Custom(_) => {
            (options.width as f64, options.height as f64)
        }
    };
    if !(16. ..=8192.).contains(&width) || !(16. ..=8192.).contains(&height) {
        return Err("Enter a size from 16 to 8192 px.".into());
    }
    let (width, height) = (width as u32, height as u32);
    let base = ExportSettings {
        format: ExportFormat::H264,
        alpha: AlphaOutput::None,
        quality: QualityTier::High,
        size: Size::new(width, height),
        frame_rate: FrameRate::new(
            u32::try_from(rate.num()).map_err(|_| "Frame rate overflow")?,
            u32::try_from(rate.den()).map_err(|_| "Frame rate overflow")?,
        ),
        range: TickRange {
            start: Ticks::new(start).map_err(|e| e.to_string())?,
            end: Ticks::new(end).map_err(|e| e.to_string())?,
        },
        audio: false,
        audio_index_playhead: None,
        motion_blur: false,
        color: if matches!(options.format, Format::Png | Format::Still) {
            OutputColor::SrgbImage
        } else {
            OutputColor::Rec709QuickTime {
                candidate: pm_protocol::color::QuickTimeTag::Cicp1_13_1,
            }
        },
        precision: Precision::Float16,
        dither: true,
        draft_from_proxies: false,
        delivery: Default::default(),
    };
    // A remembered HDR choice waits for an HDR project.
    let mut options = options.clone();
    let color = pm_render::composite::project_color(root)?;
    if color.mode != pm_protocol::color::ColorMode::Hdr {
        options.dynamic_range = pm_promedia::export_panel::DynamicRange::Sdr;
    }
    let settings = options
        .intent(has_audio, captions)?
        .engine_settings(base)?
        .ok_or("Missing render intent")?;
    settings.validate().map_err(|e| e.to_string())?;
    let summary = if options.format == Format::Still {
        let tc = pm_time::TimecodeFormat::for_rate(rate).format(rate.frame_of(start));
        format!("{}×{} · frame at {tc}", width, height)
    } else {
        // Two places at most, as the timeline's readouts: 73.53 s, 1.05 s, 10 s.
        let seconds = format!("{:.2}", pm_time::seconds_from_ticks(end - start));
        let seconds = seconds.trim_end_matches('0').trim_end_matches('.');
        let summary = format!("{frames} frames · {seconds} s · {}×{}", width, height);
        // Another rate than the composition's is said, chosen or not.
        let own = number(comp, "fps").unwrap_or(fps);
        if (fps - own).abs() > 1e-6 {
            let rate = |r: f64| {
                let shown = format!("{:.3}", r);
                shown.trim_end_matches('0').trim_end_matches('.').to_owned()
            };
            format!(
                "{summary} · {} fps · composition is {} fps",
                rate(fps),
                rate(own)
            )
        } else {
            summary
        }
    };
    // 3D layers render with the composition's saved quality unless the sheet
    // overrides it for this export: say which, and roughly how long.
    let summary = if let Some(policy) = &studio {
        let note = studio_estimate(policy, &options, frames.max(1), width as f64, height as f64);
        format!("{summary} · {note}")
    } else {
        summary
    };
    let note = note(&options, pm_time::seconds_from_ticks(end - start), frames);
    Ok(Plan {
        settings: Some(settings),
        frames,
        summary,
        note,
        captions,
        has_audio,
        studio,
    })
}
/// Retain all authored presets, including malformed legacy entries and unknown
/// fields. Same-name replacement marks predecessors archived; it never removes.
pub fn save_preset(stored: Option<Value>, name: &str, mut options: Value) -> Result<Value, String> {
    let typed = self::options(&options)?;
    typed.validate()?;
    // Main stores settings without the output name; never make a destination
    // part of a reusable preset. Existing records remain archived verbatim.
    if let Some(fields) = options.as_object_mut() {
        for field in ["name", "outputName", "destination"] {
            fields.remove(field);
        }
    }
    let name = name.trim();
    if name.is_empty() {
        return Err("Preset name is empty".into());
    }
    let mut presets = match stored {
        None => vec![],
        Some(Value::Array(a)) => a,
        Some(_) => return Err("Saved presets are not a list".into()),
    };
    for p in &mut presets {
        if p["name"] == name
            && let Some(p) = p.as_object_mut()
        {
            p.insert("archived".into(), json!(true));
        }
    }
    presets.push(json!({"id":pm_kernel::new_id("preset"),"name":name,"options":options}));
    Ok(Value::Array(presets))
}
/// Export the current project into a separate PMV4 document; the source session,
/// history and dirty state remain untouched. Every persisted asset must resolve
/// to an original. Proxy maps are deliberately absent from this interface.
/// `replace`: the person said Replace. The file there is copied into the
/// export archive, then replaced by the verified save; a save that fails
/// leaves it in place (and the archive holds a spare copy). Without it an
/// existing file is never replaced.
pub fn portable(
    snapshot: &Snapshot,
    originals: &BTreeMap<String, PathBuf>,
    destination: &Path,
    replace: bool,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    portable_with_extensions(snapshot, originals, destination, replace, cancel, |_| Ok(()))
}

/// The portable media export with extension records added to its save plan.
pub fn portable_with_extensions(
    snapshot: &Snapshot,
    originals: &BTreeMap<String, PathBuf>,
    destination: &Path,
    replace: bool,
    cancel: &AtomicBool,
    add_extensions: impl FnOnce(&mut pm_kernel::SavePlan) -> Result<(), String>,
) -> Result<PathBuf, String> {
    use pm_kernel::{
        DocumentStore,
        project_io::{MediaEntry, MediaSource, MediaTable, SaveOptions, SaveTarget},
    };
    if cancel.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    let project = snapshot.root().ok_or("Project closed")?.to_value();
    let mut media = MediaTable::default();
    if let Some(assets) = project.get("assets").and_then(pm_model::Value::as_object) {
        for (id, record) in assets.iter() {
            if cancel.load(Ordering::Acquire) {
                return Err("cancelled".into());
            }
            let key = id.to_string_lossy();
            let path = originals
                .get(&key)
                .ok_or_else(|| format!("Original media is unavailable: {key}"))?;
            let metadata = std::fs::metadata(path).map_err(|e| e.to_string())?;
            if !metadata.is_file() {
                return Err(format!("Original media is not a file: {key}"));
            }
            // Reopening verifies a retained original by MIME type as well as
            // length and hash. An imported asset may only name its version.
            let retained = pm_model::shared_tree::version_of(&project, &key).and_then(|version| {
                project
                    .get(pm_kernel::media_versions::FIELD)?
                    .get("originals")?
                    .get(version)?
                    .get("mime")
            });
            let mime = retained
                .or_else(|| record.get("mimeType"))
                .or_else(|| record.get("mime"))
                .and_then(pm_model::Value::as_str)
                .unwrap_or("application/octet-stream");
            media.insert(MediaEntry {
                id: id.clone(),
                media_type: mime.into(),
                revision: pm_kernel::new_id("media").into(),
                source: MediaSource::File {
                    path: path.clone(),
                    length: metadata.len(),
                    sha256: Some(
                        pm_kernel::project_io::hash_file(path).map_err(|e| e.to_string())?,
                    ),
                },
            });
        }
    }
    let mut store = DocumentStore::new_untitled(project);
    *store.media_mut() = media;
    let mut plan = store
        .prepare_save(
            SaveTarget::SaveAs {
                path: destination.into(),
                replace,
            },
            SaveOptions::default(),
        )
        .map_err(|e| e.to_string())?;
    add_extensions(&mut plan)?;
    if cancel.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    if replace {
        pm_export::atomic::archive_existing(destination).map_err(|e| e.to_string())?;
    }
    let receipt = plan.run().map_err(|e| e.to_string())?;
    // Publication already happened. Cancellation after this boundary reports
    // completion and retains the verified file; it must never erase user output.
    Ok(receipt.path)
}

/// PMV publication needs original bytes, but no platform encoder or GPU.
pub fn portable_capability(snapshot: &Snapshot, originals: &BTreeMap<String, PathBuf>) -> Value {
    let check = (|| -> Result<(), String> {
        let root = snapshot.root().ok_or("Project closed")?;
        let Some(assets) = root.get("assets") else {
            return Ok(());
        };
        let pm_model::NodeKind::Object(assets) = assets.kind() else {
            return Err("Invalid media catalog".into());
        };
        // Count every unreadable original so the sheet can say how many to relink.
        let offline = assets
            .keys()
            .filter(|id| {
                !originals
                    .get(&id.to_string_lossy())
                    .and_then(|path| std::fs::metadata(path).ok())
                    .is_some_and(|m| m.is_file())
            })
            .count();
        match offline {
            0 => Ok(()),
            1 => Err("1 media file is offline. Relink it to save a portable project.".into()),
            n => Err(format!(
                "{n} media files are offline. Relink them to save a portable project."
            )),
        }
    })();
    match check {
        Ok(()) => json!({"available":true}),
        Err(reason) => json!({"available":false,"reason":reason}),
    }
}

/// Actual worker-side planner + encoder initialization, never an OS-name flag.
/// No frames are fabricated or delivered; codec-init failure remains unavailable.
/// The encoders [`capabilities`] checks (the portable project is `json`).
pub const FORMATS: &[&str] = &["prores", "mp4", "webm", "png", "still"];

/// What the sheet says of a format before its first check.
pub fn unchecked(format: &str) -> Value {
    if format == "prores" && cfg!(not(target_os = "macos")) {
        return mac_only("ProRes is made on a Mac only");
    }
    json!({"available":false,"reason":"Checking…"})
}

/// A format no computer of this kind makes: the sheet's menu leaves it out.
fn mac_only(reason: &str) -> Value {
    json!({"available":false,"never":true,"reason":reason})
}

pub fn capabilities(
    snapshot: &Snapshot,
    options: &Options,
    time: f64,
    originals: &BTreeMap<String, PathBuf>,
) -> Value {
    let mut result = json!({});
    for (name, format) in [
        ("prores", Format::Prores),
        ("mp4", Format::Mp4),
        ("webm", Format::Webm),
        ("png", Format::Png),
        ("still", Format::Still),
        ("json", Format::Json),
    ] {
        if unchecked(name)["never"] == true {
            result[name] = unchecked(name);
            continue;
        }
        let mut no_hevc = false;
        let mut needs_cpu = false;
        let mut check = |codec: Codec| -> Result<(), String> {
            let mut options = options.clone();
            (options.format, options.codec) = (format, codec);
            let planned = plan(snapshot, &options, time)?;
            if format == Format::Json {
                let root = snapshot.root().ok_or("Project closed")?;
                if let Some(assets) = root.get("assets")
                    && let pm_model::NodeKind::Object(assets) = assets.kind()
                {
                    for id in assets.keys() {
                        let path = originals
                            .get(&id.to_string_lossy())
                            .ok_or_else(|| format!("Original media is unavailable: {id}"))?;
                        std::fs::File::open(path).map_err(|e| e.to_string())?;
                    }
                }
                return Ok(());
            }
            let intent = options.intent(planned.has_audio, planned.captions)?;
            if intent.sidecar != "none" {
                return Err("Caption sidecar delivery is not connected".into());
            }
            let destination = tempfile::tempdir().map_err(|e| e.to_string())?;
            let job = pm_export::render::ExportJob {
                document: snapshot.document.clone(),
                composition: snapshot.open_comp().unwrap_or_default(),
                settings: planned.settings.ok_or("Missing render settings")?,
                media: std::sync::Arc::new(pm_export::render::MediaPaths {
                    paths: originals.clone(),
                    ..Default::default()
                }),
                destination: destination
                    .path()
                    .join(format!("probe.{}", format.extension())),
                overwrite: pm_export::Overwrite::Fail,
                mode: Some(0o600),
                seed: 0,
            };
            // Offline originals are the job's to name: it refuses with their
            // names and the sheet offers Export Without Them.
            let plan = pm_export::render::plan_export_with(&job, &probe_check)
                .map_err(|e| e.to_string())?;
            use pm_export::CardLacks::{Encoder, Hevc, TenBit};
            match pm_export::OutputSink::new(&plan.spec) {
                // A previous recording may have loaded the codec here.
                #[cfg(target_os = "linux")]
                Ok(pm_export::OutputSink::Movie(sink)) => {
                    needs_cpu |= !sink.hardware_encoder();
                    Ok(())
                }
                Ok(_) => Ok(()),
                // Only an export can download the library. The sheet can
                // offer it as soon as both graphics encoders have declined.
                Err(pm_export::Error::NeedsOpenH264) => {
                    needs_cpu = true;
                    Ok(())
                }
                Err(e) => {
                    if matches!(plan.spec.codec, pm_export::Codec::Hevc { .. })
                        && matches!(e, pm_export::Error::Card(Encoder | Hevc | TenBit))
                    {
                        no_hevc = true;
                    }
                    Err(e.to_string())
                }
            }
        };
        result[name] = match check(options.codec) {
            Ok(()) => json!({"available":true}),
            Err(reason) => unavailable(&reason),
        };
        // H.264 may have opened on the processor. Probe HEVC in its own
        // right, even when the selected format works. HDR always uses HEVC.
        if cfg!(target_os = "linux") && format == Format::Mp4 {
            if options.dynamic_range == pm_promedia::export_panel::DynamicRange::Sdr {
                let other = match options.codec {
                    Codec::H264 => Codec::Hevc,
                    Codec::Hevc => Codec::H264,
                };
                if check(other).is_ok() && result[name]["available"] == false {
                    result[name]["codec"] = json!(other);
                }
            }
            if needs_cpu {
                result[name]["needsOpenH264"] = json!(true);
                #[cfg(target_os = "linux")]
                {
                    use pm_export::movie::openh264_mbps;
                    result[name]["processorMbps"] = json!({
                        "high": openh264_mbps(QualityTier::High),
                        "max": openh264_mbps(QualityTier::Max),
                    });
                }
            }
            if no_hevc {
                result[name]["noHevc"] = json!(true);
            }
        }
    }
    result
}

/// What the sheet can know before an export starts. The export job draws
/// text with the system's fonts and resolves effects, transitions and
/// extension layers against the built-in and installed definitions (a missing
/// one stops the job with its name and the choice to export without it), so
/// only the rest (media, image sequences, ...) can make a format unavailable.
/// It draws 3D, or says what the card lacks for it.
fn probe_check(
    document: &pm_model::Document,
    composition: &str,
    media: &pm_export::render::MediaPaths,
) -> Vec<pm_render::Unsupported> {
    use pm_render::capability::Feature;
    pm_render::capability::unsupported_for(document, composition, Some(media), None, true, true)
        .into_iter()
        .filter(|u| {
            !matches!(
                u.feature,
                Feature::Effects
                    | Feature::Adjustment
                    | Feature::Transition
                    | Feature::ExtensionDefinition(_)
                    | Feature::Definition(_)
                    | Feature::EffectAsset(_)
            )
        })
        .collect()
}

/// An unavailable format: one short sentence for the sheet, the planner's full
/// list as `detail` (the footer's tooltip). The engine's unsupported list names
/// every layer and can run to pages.
pub fn unavailable(reason: &str) -> Value {
    const UNSUPPORTED: &str = "the new engine cannot render this yet: ";
    let Some(list) = reason.strip_prefix(UNSUPPORTED) else {
        return json!({"available":false,"reason":reason});
    };
    let items: Vec<&str> = list.split("; ").filter(|i| !i.trim().is_empty()).collect();
    let mut kinds: Vec<&str> = Vec::new();
    for item in &items {
        let kind = item.split([':', '(']).next().unwrap_or(item).trim();
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    let short = format!(
        "{} {} in this project can’t be rendered natively yet ({}).",
        items.len(),
        if items.len() == 1 { "part" } else { "parts" },
        kinds.join(", ")
    );
    json!({"available":false,"reason":short,"detail":reason})
}

#[cfg(test)]
mod unavailable_tests {
    #[test]
    fn the_engines_list_becomes_one_sentence_with_the_list_as_detail() {
        let full = "the new engine cannot render this yet: effects (layer a in C); text: no font (layer b in C); effects (layer c in C)";
        let v = super::unavailable(full);
        assert_eq!(v["available"], false);
        assert_eq!(
            v["reason"],
            "3 parts in this project can’t be rendered natively yet (effects, text)."
        );
        assert_eq!(v["detail"], full);
        assert_eq!(super::unavailable("No encoder")["reason"], "No encoder");
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use pm_kernel::DocumentStore;
    fn fixture(extra: &str) -> Snapshot {
        let text = format!(
            r##"{{"id":"synthetic","name":"Film","w":640,"h":360,"fps":30,"dur":10,"layers":[{{"id":"caption","type":"captions","d":{{}}}}],"assets":{{}},"comps":{{}}{extra}}}"##
        );
        DocumentStore::new_untitled(pm_model::json::parse(&text).unwrap()).snapshot()
    }
    /// Whether this kind of computer makes `format`: only a Mac makes ProRes.
    fn made_here(format: &str) -> bool {
        cfg!(target_os = "macos") || format != "prores"
    }
    fn options() -> Options {
        serde_json::from_value(json!({"format":"mp4","scale":1,"width":640,"height":360,"fps":29.97,"range":"all","quality":"high","mblur":false,"audio":true,"alpha":false,"captionsBurn":true,"captionsSidecar":"none"})).unwrap()
    }
    #[test]
    fn the_planner_takes_color_tag_start_timecode_and_audio_format_from_the_sheet() {
        use pm_protocol::priority::AudioCoding;
        let asked = |extra: Value| {
            let mut v = json!({"format":"prores","profile":"422hq","scale":1,"width":640,"height":360,"fps":29.97,"range":"all","quality":"high","mblur":false,"audio":true,"alpha":false,"captionsBurn":false,"captionsSidecar":"none"});
            for (k, value) in extra.as_object().unwrap() {
                v[k] = value.clone();
            }
            plan(&fixture(""), &super::options(&v).unwrap(), 0.)
        };
        let s = asked(json!({"colorTag":"rec709","timecode":"01:00:00;00","audioCoding":"pcm16"}))
            .unwrap()
            .settings
            .unwrap();
        assert_eq!(s.color, pm_protocol::color::OutputColor::Rec709Broadcast);
        let timecode = s.delivery.timecode.unwrap();
        assert_eq!(
            (timecode.start.as_str(), timecode.drop_frame),
            ("01:00:00;00", true)
        );
        // The fixture has no sound, so there is no sound coding to choose.
        assert_eq!(s.delivery.audio_coding, None::<AudioCoding>);
        // Without the fields: today's file.
        let s = asked(json!({})).unwrap().settings.unwrap();
        assert!(matches!(
            s.color,
            pm_protocol::color::OutputColor::Rec709QuickTime { .. }
        ));
        assert_eq!(s.delivery.timecode, None);
        // A timecode the rate cannot count stops the plan with the sheet's words.
        let error = asked(json!({"timecode":"01:00:00:31"})).err().unwrap();
        assert!(error.contains("HH:MM:SS:FF"), "{error}");
    }
    #[test]
    fn hdr_delivery_follows_the_project_and_the_panel() {
        use pm_protocol::color::ColorMode;
        let mut o = options();
        o.dynamic_range = pm_promedia::export_panel::DynamicRange::Pq;
        // A remembered choice waits for an HDR project.
        let sdr = plan(&fixture(""), &o, 0.).unwrap().settings.unwrap();
        assert!(matches!(sdr.format, ExportFormat::H264));
        let hdr_project = fixture(r#","color":{"mode":"hdr"},"colorDepth":32"#);
        let root = hdr_project.root().unwrap();
        assert_eq!(
            pm_render::composite::project_color(root).unwrap().mode,
            ColorMode::Hdr
        );
        let hdr = plan(&hdr_project, &o, 0.).unwrap().settings.unwrap();
        assert_eq!(hdr.color, OutputColor::Rec2100Pq);
        assert!(matches!(
            hdr.format,
            ExportFormat::Hevc { ten_bit: true, .. }
        ));
        // Formats that hold no HDR leave the choice dormant.
        o.format = Format::Webm;
        let webm = plan(&hdr_project, &o, 0.).unwrap().settings.unwrap();
        assert_ne!(webm.color, OutputColor::Rec2100Pq);
        o.format = Format::Prores;
        let prores = plan(&hdr_project, &o, 0.).unwrap().settings.unwrap();
        assert_eq!(prores.color, OutputColor::Rec2100Pq);
    }
    #[test]
    fn a_remembered_hdr_choice_leaves_every_format_available() {
        let mut o = options();
        o.dynamic_range = pm_promedia::export_panel::DynamicRange::Pq;
        for project in [
            fixture(""),
            fixture(r#","color":{"mode":"hdr"},"colorDepth":32"#),
        ] {
            let found = capabilities(&project, &o, 0., &BTreeMap::new());
            for format in FORMATS {
                assert_eq!(found[format]["available"], made_here(format), "{format}: {found}");
            }
        }
        // What `export.plan` runs on the panel's options.
        for format in [Format::Webm, Format::Png, Format::Still] {
            o.format = format;
            let wire = serde_json::to_value(&o).unwrap();
            assert_eq!(wire["dynamicRange"], "pq");
            assert_eq!(super::options(&wire).unwrap(), o);
        }
    }
    /// The sheet must not refuse what the export job draws: text (system
    /// fonts) and effects (definitions the job loads). A real project has both.
    #[test]
    fn text_and_effects_leave_video_formats_available() {
        let project = DocumentStore::new_untitled(
            pm_model::json::parse(r##"{"id":"synthetic","compId":"C","name":"Film","w":640,"h":360,"fps":30,"dur":10,"assets":{},"comps":{},"layers":[
            {"id":"t","type":"text","from":0,"dur":10,"d":{"text":"Title"}},
            {"id":"s","type":"solid","from":0,"dur":10,"d":{"color":"#336699"},"fx":[{"type":"blur","p":{"radius":{"v":4}}}]}]}"##)
            .unwrap(),
        )
        .snapshot();
        let found = capabilities(&project, &options(), 0., &BTreeMap::new());
        for format in FORMATS {
            assert_eq!(found[format]["available"], made_here(format), "{format}: {found}");
        }
    }
    /// A working H.264 encoder says nothing about HEVC.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_sheet_checks_hevc_even_when_h264_works() {
        let mut o = options();
        let project = fixture("");
        let h264 = capabilities(&project, &o, 0., &BTreeMap::new());
        assert_eq!(h264["mp4"]["available"], true, "{h264}");
        o.codec = Codec::Hevc;
        let hevc = capabilities(&project, &o, 0., &BTreeMap::new());
        if hevc["mp4"]["available"] == false {
            assert_eq!(hevc["mp4"]["codec"], "h264", "{hevc}");
            assert_eq!(h264["mp4"]["noHevc"], true, "{h264}");
        } else {
            assert!(h264["mp4"]["noHevc"].is_null());
        }
    }
    #[test]
    fn rational_work_range_and_frame_count_match_engine_half_up_rule() {
        let s = fixture(",\"work\":[2,3.05]");
        let mut o = options();
        o.range = "work".into();
        let p = plan(&s, &o, 0.).unwrap();
        let settings = p.settings.unwrap();
        assert_eq!(p.frames, 31);
        assert_eq!(settings.frame_rate, FrameRate::new(30000, 1001));
        assert_eq!(settings.range.start.get(), 2 * pm_time::TICKS_PER_SECOND);
        assert_eq!(p.captions, 1);
        assert!(!settings.delivery.hide_captions);
        assert!(p.summary.starts_with("31 frames · 1.05 s"));
        // 181 frames at 24 fps (7.5416… s) read at two places.
        o.fps = 24.;
        let s = fixture(",\"work\":[0,7.541666666666667]");
        assert!(plan(&s, &o, 0.).unwrap().summary.contains(" · 7.54 s · "));
    }
    #[test]
    fn missing_or_invalid_work_area_refuses_instead_of_exporting_all() {
        let mut o = options();
        o.range = "work".into();
        for extra in ["", ",\"work\":[4,2]", ",\"work\":[0,20]"] {
            assert!(plan(&fixture(extra), &o, 0.).is_err());
        }
    }
    #[test]
    fn the_note_says_what_the_file_will_be_as_v1() {
        let mut o = options();
        o.range = "work".into();
        o.format = Format::Mp4;
        o.quality = "high".into();
        // 1.05 s at 16 Mbps.
        let p = plan(&fixture(",\"work\":[2,3.05]"), &o, 0.).unwrap();
        assert_eq!(p.note, "≈ 2.1 MB · 16 Mbps H.264");
        #[cfg(target_os = "linux")]
        {
            let mut settings = p.settings.unwrap();
            assert_eq!(processor_note(&settings), "≈ 3.2 MB · 24 Mbps H.264");
            settings.size = pm_protocol::common::Size::new(2160, 3840);
            for tier in [QualityTier::Draft, QualityTier::Social] {
                settings.quality = tier;
                assert!(processor_note(&settings).contains("much larger"));
            }
        }
        o.format = Format::Png;
        o.alpha = true;
        let p = plan(&fixture(",\"work\":[2,3.05]"), &o, 0.).unwrap();
        assert_eq!(p.note, "31 PNG files · transparent");
        o.format = Format::Still;
        assert_eq!(plan(&fixture(""), &o, 1.).unwrap().note, "Single PNG · transparent");
        o.format = Format::Json;
        assert_eq!(
            plan(&fixture(""), &o, 0.).unwrap().note,
            "Packs the composition and its media into one .pmv file"
        );
    }
    #[test]
    fn still_is_one_frame_at_the_authored_playhead() {
        let mut o = options();
        o.format = Format::Still;
        let p = plan(&fixture(""), &o, 2.).unwrap();
        assert_eq!(p.frames, 1);
        assert_eq!(
            p.settings.unwrap().range.start.get(),
            2 * pm_time::TICKS_PER_SECOND
        );
        assert!(p.summary.contains("frame at "));
        assert!(plan(&fixture(""), &o, f64::NAN).is_err());
    }
    #[test]
    fn preset_replacement_archives_predecessors_and_preserves_opaque_data() {
        let mut o = serde_json::to_value(options()).unwrap();
        o["future"] = json!({"keep":[1,2,3]});
        let old = json!([{"id":"old","name":"Master","options":o,"extra":"keep"},17]);
        let next = save_preset(Some(old), " Master ", o.clone()).unwrap();
        assert_eq!(next[0]["extra"], "keep");
        assert_eq!(next[0]["archived"], true);
        assert_eq!(next[1], 17);
        assert_eq!(next[2]["options"], o);
        assert_ne!(next[2]["id"], "old");
        assert!(save_preset(Some(json!({"legacy":"retain"})), "Name", o).is_err());
    }
    #[test]
    fn portable_requires_original_closure_and_never_clobbers() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let source = dir.join("original.bin");
        std::fs::write(&source, b"synthetic original").unwrap();
        let mut root = fixture("").document.to_value().unwrap();
        root.as_object_mut().unwrap().insert("assets",pm_model::json::parse(r#"{"asset":{"name":"Original","type":"image","mimeType":"application/octet-stream"}}"#).unwrap());
        let s = DocumentStore::new_untitled(root).snapshot();
        let dest = dir.join("Film.pmv");
        assert!(portable(&s, &BTreeMap::new(), &dest, false, &AtomicBool::new(false)).is_err());
        assert!(!dest.exists());
        let originals = BTreeMap::from([("asset".into(), source.clone())]);
        portable(&s, &originals, &dest, false, &AtomicBool::new(false)).unwrap();
        let reopened = pm_kernel::project_io::open_project(&dest, Default::default()).unwrap();
        let copied = dir.join("copied.bin");
        reopened
            .file
            .media
            .get("asset")
            .unwrap()
            .copy_to(&copied)
            .unwrap();
        assert_eq!(std::fs::read(copied).unwrap(), b"synthetic original");
        let saved = std::fs::read(&dest).unwrap();
        assert!(portable(&s, &originals, &dest, false, &AtomicBool::new(false)).is_err());
        assert_eq!(std::fs::read(&dest).unwrap(), saved);
        assert_eq!(std::fs::read(&source).unwrap(), b"synthetic original");
        // Told to replace: a new save, the old one kept in the export archive.
        std::fs::write(&dest, b"the last export").unwrap();
        portable(&s, &originals, &dest, true, &AtomicBool::new(false)).unwrap();
        assert!(pm_kernel::project_io::open_project(&dest, Default::default()).is_ok());
        let archived: Vec<Vec<u8>> = std::fs::read_dir(dir.join(".powermove-export-archive"))
            .unwrap()
            .map(|e| std::fs::read(e.unwrap().path()).unwrap())
            .collect();
        assert_eq!(archived, vec![b"the last export".to_vec()]);
    }
    #[test]
    fn portable_keeps_the_imported_original_online_after_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path().canonicalize().unwrap();
        let source = dir.join("title.png");
        let bytes = b"synthetic title";
        std::fs::write(&source, bytes).unwrap();
        let hash = pm_kernel::project_io::hash_file(&source).unwrap();
        let mut project = fixture("").document.to_value().unwrap();
        let fields = project.as_object_mut().unwrap();
        fields.insert(
            "assets",
            pm_model::json::parse(
                r#"{"a":{"name":"title.png","kind":"image","originalVersion":"v1"}}"#,
            )
            .unwrap(),
        );
        let manifest = json!({
            "version": 1, "baselines": {}, "owners": {"a": ["v1"]},
            "originals": {"v1": {"mime":"image/png", "length":bytes.len(), "sha256":hash}}
        });
        fields.insert(
            pm_kernel::media_versions::FIELD,
            pm_model::json::parse(&manifest.to_string()).unwrap(),
        );
        let snapshot = DocumentStore::new_untitled(project).snapshot();
        let dest = dir.join("Film.pmv");
        let originals = BTreeMap::from([("a".into(), source.clone())]);
        portable(&snapshot, &originals, &dest, false, &AtomicBool::new(false)).unwrap();
        std::fs::remove_file(source).unwrap();
        let opened = pm_kernel::project_io::open_project(&dest, Default::default()).unwrap();
        let reopened = DocumentStore::open(opened);
        let asset = reopened.media().get("a").expect("the title is online");
        assert_eq!(asset.media_type.as_str(), Some("image/png"));
        let copy = dir.join("copy.png");
        asset.copy_to(&copy).unwrap();
        assert_eq!(std::fs::read(copy).unwrap(), bytes);
    }
    #[test]
    fn cancelled_portable_job_does_not_publish_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().canonicalize().unwrap().join("cancelled.pmv");
        assert!(
            portable(
                &fixture(""),
                &BTreeMap::new(),
                &dest,
                false,
                &AtomicBool::new(true)
            )
            .is_err()
        );
        assert!(!dest.exists());
    }
}

/// Path, kind, then length, modification time and inode.
type ProbeKey = (PathBuf, String, (u64, i64, i64, u64));

/// Decode results by file identity. Proving that media decodes costs a real
/// decode, so one file is probed once however many revisions observe it.
#[derive(Default)]
pub struct MediaProbes {
    results: Mutex<HashMap<ProbeKey, Result<Option<String>, String>>>,
    runs: AtomicU64,
}
impl MediaProbes {
    /// Real decodes run so far.
    pub fn runs(&self) -> u64 {
        self.runs.load(Ordering::Relaxed)
    }
    fn result(&self, path: &Path, kind: &str) -> Result<Option<String>, String> {
        use std::os::unix::fs::MetadataExt;
        let metadata = std::fs::metadata(path).map_err(|e| e.to_string())?;
        let key = (
            path.to_path_buf(),
            kind.to_owned(),
            (
                metadata.len(),
                metadata.mtime(),
                metadata.mtime_nsec(),
                metadata.ino(),
            ),
        );
        if let Some(known) = self.results.shared().get(&key) {
            return known.clone();
        }
        self.runs.fetch_add(1, Ordering::Relaxed);
        let result = probe_media_hdr(path, kind);
        let mut results = self.results.shared();
        if results.len() >= 16_384 {
            results.clear();
        }
        results.insert(key, result.clone());
        result
    }
}
pub(crate) fn probe_media(path: &Path, kind: &str) -> Result<(), String> {
    probe_media_hdr(path, kind).map(|_| ())
}
/// [`probe_media`], with what a video's light is when it is HDR ("HLG",
/// "HDR10", "Dolby Vision 8.4"), for the Project panel.
pub(crate) fn probe_media_hdr(path: &Path, kind: &str) -> Result<Option<String>, String> {
    // A sequence read in place is ready when its first file on disk reads
    // as a still (each frame is checked again when it is drawn).
    if kind == "video"
        && let Some(sequence) = pm_render::media::native_sequence(path)
    {
        let first = (sequence.first..=sequence.last)
            .map(|n| sequence.file(n))
            .find(|f| f.is_file())
            .ok_or("No file of the image sequence is in its folder")?;
        return probe_media(&first, "image").map(|_| None);
    }
    match kind {
        "image" => pm_render::media::probe_image(path)
            .map(|_| None)
            .map_err(|issue| match issue {
                pm_render::media::ProbeIssue::Unreadable(message) => message,
                pm_render::media::ProbeIssue::Unsupported(feature) => feature.to_string(),
            }),
        "video" => pm_render::media::probe_video(path).and_then(|_| {
            use pm_media::decode::service::{DecodeService, MediaSource, ServiceConfig};
            let service = DecodeService::new(ServiceConfig {
                cache_bytes: 0,
                pool_free_bytes: 0,
                threads: 1,
                idle_sessions: 0,
                session_window: 1,
            });
            let source = MediaSource::open(path).map_err(|e| e.to_string())?;
            let mut decoder = service
                .session(&source, 0, pm_media::decode::DecodePurpose::Display)
                .map_err(|e| e.to_string())?;
            // Indexing alone cannot prove that an original decodes.
            decoder.frame(0).map_err(|e| e.to_string())?;
            Ok(source
                .probe
                .video
                .as_ref()
                .and_then(|v| v.color.hdr.as_ref())
                .map(|hdr| hdr.label()))
        }),
        _ => {
            let cache = pm_audio::SourceCache::new(1024 * 1024, 1);
            cache
                .open(path, None)
                .and_then(|source| cache.block(&source, 0, true).map(|_| None))
                .map_err(|e| e.to_string())
        }
    }
}
/// Native decoder probes; no metadata-only Ready state or proxy promotion.
pub fn observe_media(
    project: &str,
    snapshot: &Snapshot,
    originals: &BTreeMap<String, PathBuf>,
    proxies: &BTreeMap<String, PathBuf>,
    probes: &MediaProbes,
) -> Result<pm_panel_media::readiness::ObservedRuntime, String> {
    use pm_panel_media::{
        Availability, Catalog, ProxyStatus, RuntimeState, readiness::ObservedRuntime,
    };
    let catalog = Catalog::new(project.into(), snapshot.clone())
        .map_err(|_| "The project's media could not be read")?;
    let mut states = BTreeMap::new();
    let mut hdrs = BTreeMap::new();
    for (id, asset) in &catalog.assets {
        let availability = match originals.get(id) {
            None => Availability::Offline,
            // A LUT is read when an effect draws it, and refused there in a
            // sentence; here it is there or it isn't.
            Some(path) if asset.kind == "lut" => {
                if path.is_file() {
                    Availability::Ready
                } else {
                    Availability::Offline
                }
            }
            Some(path) => {
                if !matches!(asset.kind.as_str(), "image" | "video" | "audio") {
                    states.insert(id.clone(), RuntimeState::default());
                    continue;
                }
                match probes.result(path, &asset.kind) {
                    Ok(hdr) => {
                        hdrs.insert(id.clone(), hdr);
                        Availability::Ready
                    }
                    Err(e) => Availability::Failed(e),
                }
            }
        };
        states.insert(
            id.clone(),
            RuntimeState {
                availability,
                proxy: if proxies.contains_key(id) {
                    ProxyStatus::Unknown
                } else {
                    ProxyStatus::Absent
                },
                hdr: hdrs.remove(id).flatten(),
                ..Default::default()
            },
        );
    }
    Ok(ObservedRuntime::new(catalog.stamp, states))
}

#[cfg(test)]
mod probe_tests {
    use super::*;
    #[test]
    fn a_revision_never_decodes_a_file_again_until_that_file_changes() {
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("clip.png");
        std::fs::write(&file, b"not an image").unwrap();
        let project = pm_model::json::parse(
            r##"{"id":"p","name":"Synthetic","compId":"c","w":64,"h":36,"fps":30,"dur":1,"bg":"#000000","assets":{"a":{"name":"a.png","kind":"image"}},"comps":{},"layers":[]}"##,
        )
        .unwrap();
        let snapshot = pm_kernel::DocumentStore::new_untitled(project).snapshot();
        let originals = BTreeMap::from([("a".to_owned(), file.clone())]);
        let probes = MediaProbes::default();
        for _ in 0..25 {
            observe_media("p", &snapshot, &originals, &BTreeMap::new(), &probes).unwrap();
        }
        assert_eq!(probes.runs(), 1);
        std::fs::write(&file, b"replaced bytes").unwrap();
        observe_media("p", &snapshot, &originals, &BTreeMap::new(), &probes).unwrap();
        assert_eq!(probes.runs(), 2, "a changed file is decoded again");
    }

    /// An HDR video says what its light is in the Project panel: an HLG
    /// HEVC file with Dolby Vision 8.4 (as an iPhone or an HLG export writes
    /// it), the same picture without it, and an SDR file saying nothing.
    #[test]
    fn an_hdr_video_says_what_its_light_is() {
        use pm_export::*;
        let directory = tempfile::tempdir().unwrap();
        let write = |name: &str, tags: ColorTags| {
            let path = directory.path().join(name);
            let mut job = export(ExportSpec {
                width: 320,
                height: 180,
                rate: pm_time::Rate::new(24, 1).unwrap(),
                frames: 4,
                codec: Codec::Hevc {
                    bitrate_bps: 4_000_000,
                    ten_bit: true,
                },
                container: Container::Mov,
                tags,
                alpha: AlphaOutput::None,
                working: WorkingEncoding::Standard,
                dither: Dither::Off,
                audio: None,
                timecode: None,
                destination: path.clone(),
                overwrite: Overwrite::Replace,
                mode: None,
            })
            .unwrap();
            let rgba = [0.4f32, 0.5, 0.6, 1.0].repeat(320 * 180);
            for _ in 0..4 {
                job.push_frame(&pm_export::convert::WorkingFrame {
                    width: 320,
                    height: 180,
                    rgba: &rgba,
                })
                .unwrap();
            }
            job.finish().unwrap();
            path
        };
        let hlg = |dolby_vision| ColorTags::Rec2100Hlg {
            white_nits: 203,
            peak_nits: 1000,
            metadata: None,
            dolby_vision,
        };
        let originals = BTreeMap::from([
            // Only a Mac writes Dolby Vision.
            ("dv".to_owned(), write("dv.mov", hlg(cfg!(target_os = "macos")))),
            ("hlg".to_owned(), write("hlg.mov", hlg(false))),
            ("sdr".to_owned(), write("sdr.mov", ColorTags::Rec709QuickTime)),
        ]);
        let project = pm_model::json::parse(
            r##"{"id":"p","name":"Synthetic","compId":"c","w":64,"h":36,"fps":30,"dur":1,"bg":"#000000","assets":{"dv":{"name":"dv.mov","kind":"video"},"hlg":{"name":"hlg.mov","kind":"video"},"sdr":{"name":"sdr.mov","kind":"video"}},"comps":{},"layers":[]}"##,
        )
        .unwrap();
        let snapshot = pm_kernel::DocumentStore::new_untitled(project).snapshot();
        let stamp = pm_panel_media::Catalog::new("p".into(), snapshot.clone())
            .unwrap()
            .stamp;
        let observed =
            observe_media("p", &snapshot, &originals, &BTreeMap::new(), &MediaProbes::default())
                .unwrap();
        use pm_panel_media::MediaRuntime;
        let hdr = |id: &str| observed.state(&stamp, id).hdr;
        let dv = if cfg!(target_os = "macos") { "Dolby Vision 8.4" } else { "HLG" };
        assert_eq!(hdr("dv").as_deref(), Some(dv));
        assert_eq!(hdr("hlg").as_deref(), Some("HLG"));
        assert_eq!(hdr("sdr"), None);
    }

    /// A LUT asset (Apply LUT…, an agent's import) is ready when its file is
    /// there and offline when it isn't, never left loading.
    #[test]
    fn a_lut_asset_is_ready_or_offline() {
        use pm_panel_media::Availability;
        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("Look.cube");
        std::fs::write(&file, b"LUT_3D_SIZE 2\n").unwrap();
        let project = pm_model::json::parse(
            r##"{"id":"p","name":"Synthetic","compId":"c","w":64,"h":36,"fps":30,"dur":1,"bg":"#000000","assets":{"l":{"name":"Look.cube","kind":"lut","format":"cube"}},"comps":{},"layers":[]}"##,
        )
        .unwrap();
        let snapshot = pm_kernel::DocumentStore::new_untitled(project).snapshot();
        let originals = BTreeMap::from([("l".to_owned(), file.clone())]);
        let availability = |originals: &BTreeMap<String, PathBuf>| {
            use pm_panel_media::MediaRuntime;
            let stamp = pm_panel_media::Catalog::new("p".into(), snapshot.clone())
                .unwrap()
                .stamp;
            observe_media(
                "p",
                &snapshot,
                originals,
                &BTreeMap::new(),
                &MediaProbes::default(),
            )
            .unwrap()
            .state(&stamp, "l")
            .availability
        };
        assert_eq!(availability(&originals), Availability::Ready);
        std::fs::remove_file(&file).unwrap();
        assert_eq!(availability(&originals), Availability::Offline);
    }
}

#[cfg(test)]
mod size_tests {
    use super::*;
    #[test]
    fn preset_size_uses_composition_and_custom_size_preserves_authored_dimensions() {
        let s=pm_kernel::DocumentStore::new_untitled(pm_model::json::parse(r#"{"id":"p","name":"Film","w":640,"h":360,"fps":30,"dur":1,"layers":[],"assets":{}}"#).unwrap()).snapshot();
        let mut options=options(&json!({"format":"mp4","scale":0.5,"width":1000.0,"height":600.0,"fps":24,"range":"all","quality":"high","mblur":false,"audio":false,"alpha":false,"captionsBurn":false,"captionsSidecar":"none"})).unwrap();
        let half = plan(&s, &options, 0.).unwrap().settings.unwrap();
        assert_eq!(half.size, Size::new(320, 180));
        options.scale = pm_promedia::export_panel::Scale::Custom("custom".into());
        let custom = plan(&s, &options, 0.).unwrap().settings.unwrap();
        assert_eq!(custom.size, Size::new(1000, 600));
        options.format = Format::Still;
        assert_eq!(
            plan(&s, &options, 0.5)
                .unwrap()
                .settings
                .unwrap()
                .frame_rate,
            FrameRate::new(30, 1)
        );
    }
    #[test]
    fn fractional_dimensions_are_never_truncated_during_a_saved_settings_roundtrip() {
        let invalid = json!({"format":"mp4","scale":1,"width":640.25,"height":360,"fps":30,"range":"all","quality":"high","mblur":false,"audio":false,"alpha":false,"captionsBurn":false,"captionsSidecar":"none"});
        assert!(options(&invalid).is_err());
    }
}

/// Migration provenance markers describe the stored bytes, independently of
/// authored dimensions/fingerprints. Never promote an embedded proxy to original.
pub fn embedded_proxy(snapshot: &Snapshot, asset: &str) -> bool {
    let record = snapshot
        .root()
        .and_then(|r| r.get("assets"))
        .and_then(|a| a.get(asset));
    record.is_some_and(|r| {
        r.get("playbackProxy")
            .is_some_and(|n| matches!(n.kind(), pm_model::NodeKind::Bool(true)))
            || r.get("playbackProxyVersion")
                .is_some_and(|n| matches!(n.kind(),pm_model::NodeKind::Number(v) if *v!=0.))
    })
}
#[cfg(test)]
mod provenance_tests {
    use super::*;
    #[test]
    fn either_migration_proxy_marker_prevents_original_promotion() {
        let snapshot=pm_kernel::DocumentStore::new_untitled(pm_model::json::parse(r#"{"assets":{"a":{"playbackProxy":true},"b":{"playbackProxyVersion":2},"c":{"playbackProxy":false,"playbackProxyVersion":0},"d":{"fingerprint":"synthetic"}}}"#).unwrap()).snapshot();
        assert!(embedded_proxy(&snapshot, "a"));
        assert!(embedded_proxy(&snapshot, "b"));
        assert!(!embedded_proxy(&snapshot, "c"));
        assert!(!embedded_proxy(&snapshot, "d"));
        assert!(!embedded_proxy(&snapshot, "missing"));
    }
}

#[cfg(test)]
mod capability_tests {
    use super::*;
    /// The export's job draws 3D on every computer, so the sheet offers it: a
    /// card that can't says so when it is asked.
    #[test]
    fn a_3d_layer_makes_no_format_unavailable() {
        let comp = r#"{"comps":{"c":{"layers":[{"id":"box","type":"extension","d":{"definition":"powermove.3d.object"}},
            {"id":"deep","type":"shape","threeD":true,"d":{"extrusion":{"enabled":true}}}]}}}"#;
        let document = pm_model::Document::new(Some(pm_model::json::parse(comp).unwrap()), 1);
        let missing = probe_check(&document, "c", &Default::default());
        assert!(missing.iter().all(|u| !format!("{:?}", u.feature).contains("3D")), "{missing:?}");
    }
    #[test]
    fn pmv_is_platform_independent_but_requires_every_original_to_be_a_readable_file() {
        let snapshot = pm_kernel::DocumentStore::new_untitled(
            pm_model::json::parse(r#"{"assets":{"asset":{"type":"image"}}}"#).unwrap(),
        )
        .snapshot();
        let dir = tempfile::tempdir().unwrap();
        let mut originals = BTreeMap::new();
        assert_eq!(
            portable_capability(&snapshot, &originals)["available"],
            false
        );
        originals.insert("asset".into(), dir.path().to_owned());
        assert_eq!(
            portable_capability(&snapshot, &originals)["available"],
            false
        );
        let path = dir.path().join("source.bin");
        std::fs::write(&path, b"synthetic original").unwrap();
        originals.insert("asset".into(), path);
        assert_eq!(
            portable_capability(&snapshot, &originals)["available"],
            true
        );
    }
}
#[cfg(test)]
mod estimate_tests {
    use super::measured_estimate_scaled;
    use serde_json::json;
    /// The rough 3D estimate reads only the 3D layers' roles and the saved
    /// quality: what it said from the whole composition, without it.
    #[test]
    fn the_3d_estimate_says_what_the_whole_composition_said() {
        let options: pm_promedia::export_panel::Options = serde_json::from_value(json!({"format":"mp4","scale":1,"width":640,"height":360,"fps":30,"range":"all","quality":"high","mblur":false,"audio":true,"alpha":false,"captionsBurn":false,"captionsSidecar":"none"})).unwrap();
        let whole = |comp: &serde_json::Value| {
            let policy = pm_panel_studio3d::properties::export_quality(comp)?;
            let per =
                pm_panel_studio3d::properties::estimate_seconds_per_frame(&policy, 640., 360.);
            Some(format!(
                "3D render: {}",
                pm_panel_studio3d::properties::about(per * 90.)
            ))
        };
        for comp in [
            json!({"layers":[{"type":"text","d":{"text":"Title"}},{"type":"solid","d":{"definition":"powermove.3d.object"}}],"studioQuality":"draft"}),
            json!({"layers":[{"type":"solid","d":{"definition":"powermove.3d.camera"}}]}),
            json!({"layers":[{"type":"text","d":{"text":"no 3D"}}],"studioQuality":"final"}),
            json!({"layers":[]}),
        ] {
            let quality = comp.get("studioQuality").cloned();
            let mut expected = comp.clone();
            if let Some(name) = quality.as_ref().and_then(|q| q.as_str()) {
                expected["studioQuality"] = {
                    let mut old = pm_scene3d::quality::standard();
                    old["preset"] = json!(name);
                    old
                };
            }
            let mut stored = comp.clone();
            if let Some(q) = &quality {
                stored["studioQuality"] =
                    expected.get("studioQuality").cloned().unwrap_or(q.clone());
            }
            let document = pm_model::Document::new(
                Some(pm_model::json::parse(&stored.to_string()).unwrap()),
                1,
            );
            let node = document.root().unwrap();
            assert_eq!(
                super::studio_quality(node).map(|q| super::studio_estimate(&q, &options, 90, 640., 360.)),
                whole(&stored),
                "{comp}"
            );
        }
    }
    fn ready(min: f64, max: f64) -> serde_json::Value {
        json!({"status":"ready","estimate":{"width":1920,"height":1080,"frames":120,
            "render":{"totalMs":{"min":min,"max":max}}}})
    }
    #[test]
    fn the_sheet_says_measuring_then_the_measured_range() {
        let say = |s: &serde_json::Value, w| {
            measured_estimate_scaled(s, w, 1080, 120, 1., false)
        };
        assert_eq!(say(&json!({"status":"queued"}), 1920).unwrap(), "3D render: measuring…");
        assert_eq!(say(&json!({"status":"measuring","completed":3,"total":8}), 1920).unwrap(), "3D render: measuring…");
        assert_eq!(say(&ready(660_000., 3_780_000.), 1920).unwrap(), "3D render: 11–63\u{a0}min");
        assert_eq!(say(&ready(2_280_000., 11_520_000.), 1920).unwrap(), "3D render: 38\u{a0}min–3.2\u{a0}h");
        assert_eq!(say(&ready(400_000., 440_000.), 1920).unwrap(), "3D render: about 7\u{a0}min");
        assert_eq!(say(&ready(95_000., 140_000.), 1920).unwrap(), "3D render: about 2\u{a0}min");
        // Another size's measurement: the new one is on its way.
        assert_eq!(say(&ready(660_000., 3_780_000.), 960).unwrap(), "3D render: measuring…");
        // Nothing measured, or a failure: the static guess stays.
        assert_eq!(say(&json!({"status":"idle"}), 1920), None);
        assert_eq!(say(&json!({"status":"failed","message":"x"}), 1920), None);
    }
}

#[cfg(test)]
mod scale_estimate_tests {
    #[test]
    fn changing_scale_invalidates_the_previous_estimate() {
        let mut state=serde_json::json!({"status":"ready","estimate":{"width":1920,"height":1080,"frames":30,
            "renderScale":0.75,"render":{"totalMs":{"min":30000,"max":32000}}}});
        let say=|s:&serde_json::Value,scale|super::measured_estimate_scaled(s,1920,1080,30,scale,false).unwrap();
        assert!(say(&state,0.75).contains("about"));
        assert!(say(&state,1.).contains("measuring"));
        state["estimate"].as_object_mut().unwrap().remove("renderScale");
        assert!(say(&state,1.).contains("about"));
        assert!(say(&state,0.75).contains("measuring"));
        // So does choosing High.
        let high=|s:&serde_json::Value|super::measured_estimate_scaled(s,1920,1080,30,1.,true).unwrap();
        assert!(high(&state).contains("measuring"));
        state["estimate"]["high"]=true.into();
        assert!(high(&state).contains("about"));
        assert!(say(&state,1.).contains("measuring"));
    }
}
