//! What another machine doesn't take. When it can't be told, it isn't taken.

use pm_export::render::{ExportJob, JobError, plan_export_for};
use pm_protocol::color::OutputColor;
use pm_protocol::priority::{AlphaOutput, DeliveryOptions, ExportFormat, ExportSettings};
use pm_protocol::snapshot::CompatSource;
use pm_render::Renderer;

use crate::contract::limits;

/// One thing in the export that keeps it on this Mac.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Refusal {
    /// How it is delivered.
    Delivery(&'static str),
    /// An effect, a transition or, `None`, the layer's own shader draws
    /// another picture on every graphics card (`Renderer::bent_by_noise`).
    Noise { layer: String, by: Option<String> },
    /// Text in an SVG that can't become shapes.
    SvgText { asset: String, why: String },
    Media { asset: String, why: String },
    TooLarge(String),
    /// A field of the project this app doesn't know.
    Field(String),
    /// What the engine itself can't draw there: 3D, a clip without a file, an
    /// effect nobody installed.
    Engine(String),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Delivery(what) => f.write_str(what),
            Refusal::Noise { layer, by: Some(by) } => {
                write!(f, "{by} on {layer} draws by noise that no two graphics cards share")
            }
            Refusal::Noise { layer, by: None } => {
                write!(f, "{layer} draws by noise that no two graphics cards share")
            }
            Refusal::SvgText { asset, why } => write!(f, "{asset}: {why}"),
            Refusal::Media { asset, why } => write!(f, "{asset}: {why}"),
            Refusal::TooLarge(what) => f.write_str(what),
            Refusal::Field(name) => write!(f, "the project has a field nobody knows: {name}"),
            Refusal::Engine(what) => f.write_str(what),
        }
    }
}

/// Refuses what is delivered only from a Mac. Every setting is named here: a
/// new one doesn't compile until someone decides about it.
pub fn settings(settings: &ExportSettings) -> impl Iterator<Item = Refusal> {
    let ExportSettings {
        format,
        alpha,
        quality: _,
        size,
        frame_rate: _,
        range: _,
        audio: _,
        audio_index_playhead: _,
        motion_blur: _,
        color,
        precision: _,
        dither: _,
        draft_from_proxies,
        delivery:
            DeliveryOptions {
                audio_coding: _,
                timecode: _,
                hide_captions: _,
                preview: _,
                sequence_name: _,
                without_dolby_vision,
                compat,
                bitrate_kbps: _,
                web: _,
            },
    } = settings;
    let side = size.width.max(size.height);
    let hevc = matches!(format, ExportFormat::Hevc { .. });
    let refused = [
        (matches!(format, ExportFormat::ProRes { .. }), "ProRes is made on a Mac"),
        (hevc && *alpha != AlphaOutput::None, "HEVC with transparency is made on a Mac"),
        (
            hevc && *color == OutputColor::Rec2100Hlg && !without_dolby_vision,
            "Dolby Vision is made on a Mac",
        ),
        (
            *format == ExportFormat::H264 && side > 4096,
            "H.264 is at most 4096 pixels wide and tall",
        ),
        (side > limits::SIDE, "the picture is larger than 8192 pixels"),
        (matches!(format, ExportFormat::Webm { .. }), "WebM is made on a Mac"),
        (*draft_from_proxies, "a draft is drawn from the proxies on this Mac"),
        (
            compat.iter().any(|c| *c != CompatSource::RasterOverride),
            "an extension draws in its own window",
        ),
    ];
    refused.into_iter().filter(|(is, _)| *is).map(|(_, what)| Refusal::Delivery(what))
}

/// Refuses what is in the picture. `renderer` is like the other machine's.
pub fn project(job: &ExportJob, renderer: &Renderer) -> Vec<Refusal> {
    let mut out = vec![];
    for bent in renderer.bent_by_noise(&job.document, &job.composition) {
        let layer = layer_name(job, &bent.composition, &bent.layer);
        out.push(Refusal::Noise { layer, by: bent.by });
    }
    // The plan says the same with ids, which no person knows.
    let cannot = renderer.unsupported_with_media(&job.document, &job.composition, &*job.media);
    let said: Vec<_> = cannot.iter().map(ToString::to_string).collect();
    out.extend(cannot.into_iter().map(|u| {
        let layer = u.composition.zip(u.layer).map(|(c, l)| layer_name(job, &c, &l));
        Refusal::Engine(match layer {
            Some(layer) => format!("{} ({layer})", u.feature),
            None => u.feature.to_string(),
        })
    }));
    match plan_export_for(job, renderer) {
        Ok(_) => {}
        Err(JobError::Unsupported(what)) => {
            let texts = what.into_iter().map(|p| p.text);
            out.extend(texts.filter(|w| !said.contains(w)).map(Refusal::Engine));
        }
        Err(other) => out.push(Refusal::Engine(other.to_string())),
    }
    out
}

fn layer_name(job: &ExportJob, composition: &str, layer: &str) -> String {
    use pm_eval::node::{array, is_str, member, string};
    let comp = member(member(job.document.root(), "comps"), composition);
    let layers = array(member(comp, "layers")).unwrap_or(&[]);
    let named = layers.iter().find(|l| is_str(member(Some(l), "id"), layer));
    string(member(named, "name")).map_or_else(|| layer.to_owned(), |n| n.to_string_lossy())
}
