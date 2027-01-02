//! Media sources into working textures (plan sections 9, 10, 13).
//!
//! Images come from `pm-media`'s readers at their native depth; video
//! frames from the decode service, selected by section 5 rule 7. Both reach
//! the GPU without copies through `pm-gpu`'s decode-in import, are
//! normalized there or directly in the source pass (section 13). The source
//! pass (`shaders/source.wgsl`) handles chroma upsampling, matrix, transfer and
//! primaries into the working encoding, and premultiplication.

use pm_text::file_version::FileVersion;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use pm_color::alpha::{shader_code, source_plan};
use pm_color::chroma::{Factors, Filter, filters, sample_origin};
use pm_color::ycbcr::Matrix;
use pm_gpu::decode_in::deinterlace::{CodeSpace, Deinterlacer, FieldPass};
use pm_gpu::decode_in::{DecodeImporter, ImportedFrame, Normalized};
use pm_gpu::{Target, working_format};
use pm_media::decode::scrub::{ScrubStats, ViewerDecode, Want};
use pm_media::decode::service::{
    DecodeService, MediaLease, MediaSource, MediaUsage, ServiceConfig,
};
use pm_media::interpret::{Interpretation, ToneMap, resolve_video};
use pm_media::pool::FramePool;
use pm_media::probe::color::{ContentLight, HdrFormat, MasteringDisplay};
use pm_media::probe::VideoProbe;
use pm_media::decode::DecodePurpose;
use pm_protocol::color::{
    AlphaMode, ChromaSiting, ColorDescription, MatrixCoefficients, Precision, Primaries, Transfer,
    WorkingEncoding,
};

use crate::capability::Feature;
use crate::footage::{Geometry, Orient, Pick, Timing};
use crate::pipelines::{Pipelines, SourceUniform, bytes_of};

#[path = "media/prewarm.rs"]
mod prewarm;
pub(crate) mod stills;
pub(crate) use prewarm::PlannedVideoDraw;

/// Why a media file cannot be drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeIssue {
    Unsupported(Feature),
    Unreadable(String),
}

/// What the source pass needs to know about a source.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SourceColor {
    /// Legacy WebGL video uploads are RGBA8 even in a float composition.
    pub unorm8: bool,
    pub transfer: Transfer,
    pub primaries: Primaries,
    pub matrix: MatrixCoefficients,
    pub siting: ChromaSiting,
    pub alpha: AlphaMode,
    /// HDR input tone mapping (PQ and HLG sources in Standard, section 9).
    pub tone_map: Option<ToneMap>,
    /// Chromaticities (red, green, blue, white x/y) replacing `primaries`
    /// (PNG `cHRM`, OpenEXR): converted to Rec.709 in linear light, the
    /// white adapted to D65 (Bradford, ICC.1 Annex E).
    pub chromaticities: Option<[f64; 8]>,
    /// A pure power decoding exponent replacing `transfer` (PNG `gAMA`
    /// alone: linear = code^(1/gamma)).
    pub power: Option<f32>,
}

pub(crate) fn stamp(path: &Path) -> Option<(u64, u128)> {
    // Within a frame, one look at each file (`StampFrame`).
    FRAME_STAMPS.with(|f| {
        let mut f = f.borrow_mut();
        let FrameStamps {
            frame,
            active,
            seen,
            reads,
        } = &mut *f;
        // Every look is noted for whoever binds what was drawn to the
        // files it was drawn from ([`note_reads`]).
        let mut look = |path: &Path| {
            let version = stat_version(path);
            if let Some(reads) = reads {
                reads.push((path.to_path_buf(), version));
            }
            version.map(cache_stamp)
        };
        if !*active {
            return look(path);
        }
        if let Some((at, found)) = seen.get_mut(path) {
            if *at != *frame {
                *at = *frame;
                *found = look(path);
            }
            return *found;
        }
        let found = look(path);
        // Bounded: a project with more files than this looks again.
        if seen.len() >= 4096 {
            seen.clear();
        }
        seen.insert(path.to_path_buf(), (*frame, found));
        found
    })
}

/// The files a thread's frames have looked at (`StampFrame`): kept across
/// frames so a frame allocates nothing for a file seen before, and valid
/// only for the frame that read them.
#[derive(Default)]
struct FrameStamps {
    frame: u64,
    active: bool,
    seen: HashMap<PathBuf, (u64, Option<(u64, u128)>)>,
    /// The versions looked at since [`note_reads`], while it is on.
    reads: Option<Vec<(PathBuf, Option<FileVersion>)>>,
}

/// From now on this thread's renders note the version of every file they
/// look at: media, vector art, 3D textures and effect resources are read
/// (or taken from a cache) under the version seen, one look per file and
/// frame. [`take_reads`] hands them over. A frame kept under a key taken
/// from its files' versions (a frame cache, rendered frames on disk) is
/// that key's picture only when every version it read is the key's.
pub fn note_reads() {
    FRAME_STAMPS.with(|f| f.borrow_mut().reads = Some(Vec::new()));
}

/// The versions looked at since [`note_reads`] (`None`: a file that could
/// not be looked at), in order; noting stops.
pub fn take_reads() -> Vec<(PathBuf, Option<FileVersion>)> {
    FRAME_STAMPS.with(|f| f.borrow_mut().reads.take().unwrap_or_default())
}

thread_local! {
    static FRAME_STAMPS: std::cell::RefCell<FrameStamps> = std::cell::RefCell::new(FrameStamps::default());
}

/// While alive, [`stamp`] on this thread reads each file's size and
/// modification time once (docs/engine/perfbench.md): a frame placing one
/// image in many layers asked the file system once per layer and per probe.
/// A frame then sees one state of every file; the next frame looks again.
pub(crate) struct StampFrame {
    outer: bool,
}

impl StampFrame {
    pub(crate) fn begin() -> StampFrame {
        let outer = FRAME_STAMPS.with(|f| {
            let mut f = f.borrow_mut();
            let outer = !f.active;
            if outer {
                f.active = true;
                f.frame += 1;
            }
            outer
        });
        StampFrame { outer }
    }
}

impl Drop for StampFrame {
    fn drop(&mut self) {
        if self.outer {
            FRAME_STAMPS.with(|f| f.borrow_mut().active = false);
        }
    }
}

/// One look at the file: its version ([`pm_text::file_version`], the
/// identity the font registry and the keys of rendered frames use too).
fn stat_version(path: &Path) -> Option<FileVersion> {
    pm_perf::bump(pm_perf::Counter::FileStats);
    FileVersion::of(path)
}

/// One look at the file as the caches key it ([`cache_stamp`]): what a
/// read of a sequence's file is checked against before and after.
pub(crate) fn stat_stamp(path: &Path) -> Option<(u64, u128)> {
    stat_version(path).map(cache_stamp)
}

/// A version as the caches key it: the length, and the rest in one number
/// (device, inode and status-change time over the modification time), so
/// replacement and same-size edits stay observable even if a caller
/// restores the modification time.
fn cache_stamp(version: FileVersion) -> (u64, u128) {
    use std::hash::{Hash, Hasher};
    let mut node = std::collections::hash_map::DefaultHasher::new();
    (version.device, version.inode, version.changed).hash(&mut node);
    (
        version.len,
        (u128::from(node.finish()) << 64) | u128::from(version.modified),
    )
}

/// How the source pass reads a still: its colour, and whether ColorSync
/// converts the samples first.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InterpretedStill {
    /// The source pass's reading of the texture it receives.
    pub color: SourceColor,
    /// The embedded ICC profile is neither sRGB nor Display P3: ColorSync
    /// converts the samples first (ICC.1 in float), reading their alpha this
    /// way ([`pm_media::image::imageio::convert_to_linear_srgb`]); the
    /// texture is then premultiplied linear Rec.709, as `color` says.
    pub colorsync: Option<AlphaMode>,
}

/// The facts of a still the reading needs, without its samples.
#[derive(Debug, Clone, PartialEq)]
struct StillFacts {
    color: pm_media::image::ImageColor,
    float: bool,
    /// Y′CbCr planes (AVIF).
    planar: bool,
    /// Deeper than 8 bits per sample (or float).
    deep: bool,
    /// Its pixels, width and height.
    size: (usize, usize),
}

impl StillFacts {
    /// Whether a viewer frame reads a preview of this still (decoded no
    /// larger than it is drawn) instead of the whole of it. Only ordinary
    /// SDR is subsampled: deep, HDR, custom gamma or profile and interpreted
    /// sources keep their native reader and float storage.
    fn previewed(&self, interpreted: bool) -> bool {
        !self.deep
            && !self.planar
            && self.color.gamma.is_none()
            && self.color.cicp.is_none()
            && self.color.chromaticities.is_none()
            && matches!(
                self.color.icc_class,
                None | Some(pm_media::image::icc::IccClass::Srgb)
            )
            && !interpreted
    }
    fn preview_edge(&self, ask: stills::StillAsk) -> Option<u32> {
        ask.edge.filter(|&edge| {
            self.previewed(ask.interpreted) && (edge as usize) < self.size.0.max(self.size.1)
        })
    }

    fn of(still: &pm_media::image::StillImage) -> StillFacts {
        StillFacts {
            color: still.color.clone(),
            float: still.float,
            planar: still.frame.format.layout == pm_media::frame::Layout::Planar,
            deep: still.float || still.bit_depth > 8,
            size: (still.frame.format.width, still.frame.format.height),
        }
    }
}

/// How a still is read, with Interpret Footage overrides (empty for none),
/// from its file's color facts (`pm_media::interpret::interpret_still`, the
/// reading the sheet shows):
///
/// - an ICC profile: sRGB and Display P3 by matrix; any other through
///   ColorSync (ICC.1, relative colorimetric, in float);
/// - H.273 code points (PNG `cICP`, AVIF `colr`): primaries, transfer and,
///   for Y′CbCr, the matrix; PQ and HLG decoded per BT.2100 and tone mapped
///   to SDR white (BT.2390 EETF, 203 cd/m², BT.2408) as video is;
/// - chromaticities (PNG `cHRM`, OpenEXR): converted to Rec.709 with the
///   white adapted to D65 (Bradford); PNG `gAMA` alone: a pure power;
/// - otherwise sRGB.
///
/// Every override replaces the file's reading of that value.
fn still_reading(
    facts: &StillFacts,
    interp: &Interpretation,
) -> Result<InterpretedStill, ProbeIssue> {
    let color = &facts.color;
    let unsupported = |what: String| Err(ProbeIssue::Unsupported(Feature::Media(what)));
    // Y′CbCr samples (AVIF): the matrix of their code points (a profile
    // replaces only primaries and transfer), sited as video's are.
    let matrix = if facts.planar {
        let m = color.cicp.map_or(2, |c| c[2]);
        match pm_media::interpret::still_cicp([1, 13, m, 1]) {
            Some((_, _, m)) => m,
            None => return unsupported(format!("AVIF stills with matrix coefficients {m}")),
        }
    } else {
        MatrixCoefficients::Identity
    };
    let siting = match color.chroma_location {
        Some(1) => ChromaSiting::Center,
        Some(2) => ChromaSiting::TopLeft,
        Some(3) => ChromaSiting::Top,
        Some(4) => ChromaSiting::BottomLeft,
        Some(5) => ChromaSiting::Bottom,
        // Untagged chroma is sited left (type 0), as video's.
        _ => ChromaSiting::Left,
    };
    let converted = |alpha, colorsync| InterpretedStill {
        color: SourceColor {
            unorm8: false,
            transfer: Transfer::Linear,
            primaries: Primaries::Bt709,
            matrix,
            siting,
            alpha: match alpha {
                AlphaMode::Opaque => AlphaMode::Opaque,
                _ => AlphaMode::Premultiplied,
            },
            tone_map: None,
            chromaticities: None,
            power: None,
        },
        colorsync,
    };
    if color.converted {
        return Ok(converted(color.alpha, None));
    }
    let si = pm_media::interpret::interpret_still(color, facts.float, interp);
    let r = &si.reading;
    if si.colorsync {
        return Ok(converted(r.alpha.value, Some(r.alpha.value)));
    }
    if let Some(c) = color.cicp.filter(|_| color.icc_class.is_none())
        && pm_media::interpret::still_cicp(c).is_none()
    {
        return unsupported(format!(
            "stills with color primaries {} and transfer {}",
            c[0], c[1]
        ));
    }
    let profile = color.icc_class.is_some();
    Ok(InterpretedStill {
        color: SourceColor {
            unorm8: false,
            transfer: r.transfer.value,
            primaries: r.primaries.value,
            matrix,
            siting,
            alpha: r.alpha.value,
            tone_map: r.tone_map,
            chromaticities: color
                .chromaticities
                .filter(|_| interp.primaries.is_none() && !profile)
                .map(|c| c.map(f64::from)),
            power: color
                .gamma
                .filter(|_| interp.transfer.is_none() && !profile)
                .map(|g| 1.0 / g),
        },
        colorsync: None,
    })
}

/// Answers about a file kept per path, size, and modification time:
/// capability routing asks at every document revision, and decoding a still
/// or opening and indexing a video must not repeat each time.
type StampCache<T> = OnceLock<Mutex<HashMap<(PathBuf, u64, u128), T>>>;

/// `compute`'s answer for `path` as it is on disk, computed once per size
/// and modification time; None when the file is offline.
fn per_stamp<T: Clone>(
    cache: &'static StampCache<T>,
    path: &Path,
    compute: impl FnOnce() -> T,
) -> Option<T> {
    let (len, modified) = stamp(path)?;
    let key = (path.to_path_buf(), len, modified);
    let map = cache.get_or_init(Default::default);
    if let Some(v) = map.lock().unwrap().get(&key) {
        return Some(v.clone());
    }
    let v = compute();
    map.lock().unwrap().insert(key, v.clone());
    Some(v)
}

/// How `path`'s video stores its codes: R′G′B′ (`CodecInfo::is_rgb`), or
/// Y′CbCr in the range the file says (its reading before any override).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StoredCodes {
    Rgb,
    YCbCr(pm_protocol::color::Range),
}

/// What a converted copy needs of its original: how it stores its codes,
/// its colour tags and its codec (Electron's reading depends on it).
#[derive(Clone, Debug)]
pub(crate) struct OriginalFacts {
    pub codes: StoredCodes,
    pub color: pm_media::probe::color::ColorInfo,
    pub codec: String,
}

/// [`OriginalFacts`] of `path`; `None` when the file is offline or has no
/// video. Read once per file stamp.
pub(crate) fn original_facts(path: &Path) -> Option<OriginalFacts> {
    static CACHE: StampCache<Option<OriginalFacts>> = OnceLock::new();
    per_stamp(&CACHE, path, || {
        let source = MediaSource::open(path).ok()?;
        let video = source.probe.video.as_ref()?;
        Some(OriginalFacts {
            codes: if video.codec.is_rgb() {
                StoredCodes::Rgb
            } else {
                StoredCodes::YCbCr(video.color.interpreted.range)
            },
            color: video.color.clone(),
            codec: video.codec.codec.clone(),
        })
    })
    .flatten()
}

fn offline(path: &Path) -> String {
    format!("{} is offline", path.display())
}

/// What a still reads as, or why it cannot be drawn: unreadable (including
/// the files today's importer rejects), animated, or outside the still
/// classes ([`crate::stills::check`]). Decoded once per size and
/// modification time; each interpretation is then resolved from its facts.
fn still_facts(path: &Path) -> Result<StillFacts, ProbeIssue> {
    still_facts_from(path, None)
}

static STILL_FACTS: StampCache<Result<StillFacts, ProbeIssue>> = OnceLock::new();

/// Fast first-sight path for large 8-bit sRGB PNG/JPEG stills when a viewer
/// preview edge is requested: probes the header, decodes only the requested
/// thumbnail via ImageIO, validates it with [`crate::stills::check`], and
/// populates `STILL_FACTS` without decoding the full-resolution image first.
/// A file that does not end as its format does (still being copied, or cut
/// off) is left to the whole decode, which reports it.
pub(super) fn try_preview_first(
    path: &Path,
    pool: &FramePool,
    ask: stills::StillAsk,
) -> Option<(pm_media::image::StillImage, u32)> {
    use pm_media::image::{ImageFormat, icc::IccClass};
    use std::io::{Read, Seek, SeekFrom};

    let edge = ask.edge?;
    if ask.interpreted || ask.rendition != pm_media::image::Rendition::default() {
        return None;
    }
    let mut head = [0u8; 29];
    let mut file = std::fs::File::open(path).ok()?;
    let n = file.read(&mut head).ok()?;
    let format = pm_media::image::sniff(&head[..n]);
    let ending: &[u8] = match format {
        ImageFormat::Png => b"IEND\xAE\x42\x60\x82",
        ImageFormat::Jpeg => b"\xFF\xD9",
        _ => return None,
    };
    let mut tail = vec![0u8; ending.len()];
    file.seek(SeekFrom::End(-(ending.len() as i64))).ok()?;
    file.read_exact(&mut tail).ok()?;
    if tail != ending {
        return None;
    }
    match format {
        ImageFormat::Png => {
            if n < 29 || &head[12..16] != b"IHDR" || head[24] > 8 {
                return None;
            }
            let chunks = pm_media::image::png_color::PngChunks::read(path).ok()??;
            if chunks.cicp.is_some() || chunks.mastering_peak.is_some() {
                return None;
            }
            if !chunks.iccp
                && !chunks.srgb
                && (chunks.chrm.is_some() || chunks.gamma.is_some())
            {
                return None;
            }
        }
        ImageFormat::Jpeg => {
            // Deep and CMYK JPEGs keep their native reader; ImageIO reports
            // the depth it decodes them to.
            if !matches!(pm_media::image::jpeg::samples(path), Ok((8, 1 | 3))) {
                return None;
            }
        }
        _ => return None,
    }
    let (native_w, native_h, depth) = pm_media::image::imageio::preview_probe(path)?;
    if depth > 8 || native_w.max(native_h) <= edge {
        return None;
    }
    let mut still = pm_media::image::imageio::read_preview(path, pool, edge).ok()?;
    still.format = format;
    if still.float
        || still.bit_depth > 8
        || still.frame.format.layout != pm_media::frame::Layout::Rgba
        || still.color.gamma.is_some()
        || still.color.cicp.is_some()
        || still.color.chromaticities.is_some()
        || still.color.gain_map
        || !matches!(still.color.icc_class, None | Some(IccClass::Srgb))
    {
        return None;
    }
    if crate::stills::check(path, &still).is_err() {
        return None;
    }
    let facts = StillFacts {
        color: still.color.clone(),
        float: false,
        planar: false,
        deep: false,
        size: (native_w as usize, native_h as usize),
    };
    let _ = per_stamp(&STILL_FACTS, path, || Ok(facts));
    Some((still, edge))
}

/// [`still_facts`] taken from `decoded`, the whole still a worker just read
/// at this stamp, so that it is not decoded a second time for its facts.
fn still_facts_from(
    path: &Path,
    decoded: Option<&pm_media::image::StillImage>,
) -> Result<StillFacts, ProbeIssue> {
    per_stamp(&STILL_FACTS, path, || {
        if let Ok(Some(a)) = pm_media::image::animation(path)
            && a.frames > 1
        {
            return Err(ProbeIssue::Unsupported(Feature::ImageSequence));
        }
        crate::stills::rejected(path).map_err(ProbeIssue::Unreadable)?;
        let read;
        let still = match decoded {
            Some(still) => still,
            None => {
                pm_perf::bump(pm_perf::Counter::StillDecodes);
                read = pm_media::image::read(path, &FramePool::new(0))
                    .map_err(|e| ProbeIssue::Unreadable(format!("{}: {e}", path.display())))?;
                &read
            }
        };
        crate::stills::check(path, still).map_err(ProbeIssue::Unsupported)?;
        Ok(StillFacts::of(still))
    })
    .unwrap_or_else(|| Err(ProbeIssue::Unreadable(offline(path))))
}

/// Whether `path` at its stamp was found unreadable as a still (truncated,
/// corrupt, not permitted): an image sequence draws that frame's card.
pub(crate) fn still_unreadable(path: &Path) -> bool {
    matches!(
        known_still_facts(path),
        Some(Err(ProbeIssue::Unreadable(_)))
    )
}

/// Files whose read failed at a stamp (the decode failed, or the file kept
/// changing while it was read): an image sequence shows that frame's card
/// until the file changes again.
static DECODE_FAILED: OnceLock<Mutex<HashMap<PathBuf, (u64, u128)>>> = OnceLock::new();

/// Notes that reading `path` as it is now failed.
pub(crate) fn note_decode_failed(path: &Path) {
    if let Some(now) = stat_stamp(path) {
        let mut failed = DECODE_FAILED.get_or_init(Mutex::default).lock().unwrap();
        if failed.len() >= 4096 {
            failed.clear();
        }
        failed.insert(path.to_path_buf(), now);
    }
}

/// Whether reading `path` at its stamp failed ([`note_decode_failed`]).
pub(crate) fn decode_failed(path: &Path) -> bool {
    let Some(now) = stamp(path) else {
        return false;
    };
    DECODE_FAILED
        .get()
        .is_some_and(|failed| failed.lock().unwrap().get(path) == Some(&now))
}

#[cfg(test)]
thread_local! {
    /// Runs while a sequence's file is read (a test's concurrent writer).
    pub(crate) static DURING_READ: std::cell::RefCell<Option<Box<dyn FnMut(&Path)>>> =
        const { std::cell::RefCell::new(None) };
    /// Fails the next still decodes (a decode failing after good facts).
    pub(crate) static FAIL_DECODE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The pixel size of the still at `path` at its stamp, once it was read.
pub(crate) fn still_size(path: &Path) -> Option<(usize, usize)> {
    known_still_facts(path)?.ok().map(|f| f.size)
}

/// The facts of `path` at its stamp when they were read already.
fn known_still_facts(path: &Path) -> Option<Result<StillFacts, ProbeIssue>> {
    still_facts_at(path, stamp(path)?)
}

fn still_facts_at(
    path: &Path,
    (len, modified): (u64, u128),
) -> Option<Result<StillFacts, ProbeIssue>> {
    STILL_FACTS
        .get()?
        .lock()
        .unwrap()
        .get(&(path.to_path_buf(), len, modified))
        .cloned()
}

/// Whether an image file can be drawn: readable, not animated, in a tested
/// still class ([`crate::stills`]), with a color reading the engine
/// converts. Image layers at every level and 3D material maps read the same
/// native-depth samples.
pub fn probe_image(path: &Path) -> Result<(), ProbeIssue> {
    let facts = still_facts(path)?;
    still_reading(&facts, &Interpretation::default()).map(|_| ())
}

/// [`probe_image`] for an asset with Interpret Footage overrides.
pub fn probe_interpreted_image(path: &Path, interp: &Interpretation) -> Result<(), ProbeIssue> {
    let facts = still_facts(path)?;
    still_reading(&facts, interp).map(|_| ())
}

/// A still's reading with Interpret Footage overrides
/// ([`pm_media::interpret::interpret_still`], which the sheet shows).
pub fn interpreted_image_color(
    still: &pm_media::image::StillImage,
    interp: &Interpretation,
) -> Result<InterpretedStill, ProbeIssue> {
    still_reading(&StillFacts::of(still), interp)
}

/// Whether a still's samples are deeper than 8 bits (or HDR): its texture is
/// then never stored below half float.
pub(crate) fn deep_still(path: &Path) -> bool {
    still_facts(path).is_ok_and(|f| {
        f.deep
            || f.color
                .cicp
                .is_some_and(|c| matches!(c[1], 16 | 18) && f.color.icc_class.is_none())
    })
}

/// What the HDR media in a document holds, for delivery and the viewer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HdrContent {
    /// The brightest light the sources can hold, in cd/m².
    pub peak_nits: f64,
    /// The brightest source's mastering display.
    pub mastering: Option<MasteringDisplay>,
    /// The highest levels, when every HDR source states them.
    pub content_light: Option<ContentLight>,
}

/// One source's reading of its light, per file stamp.
#[derive(Clone)]
struct SourceLight {
    peak_nits: f64,
    mastering: Option<MasteringDisplay>,
    content_light: Option<ContentLight>,
}

/// Summarizes the HDR video and stills `composition` can show, through its precomps and
/// read through Interpret Footage. Comp-wide rather than per frame, so the tone
/// map doesn't move between shots. Only headers are read, one file per thread
/// up to four, once per file stamp.
pub fn hdr_content(
    document: &pm_model::Document,
    composition: &str,
    resolver: &dyn crate::assets::AssetResolver,
) -> HdrContent {
    use pm_eval::node;
    let mut content = HdrContent::default();
    let Some(root) = document.root() else {
        return content;
    };
    let clips: Vec<_> = crate::capability::shown_assets(root, composition)
        .into_iter()
        .filter_map(|id| {
            let record = node::member(node::member(Some(root), "assets"), &id);
            let kind = node::member(record, "kind");
            let still = node::is_str(kind, "image");
            if !still && !node::is_str(kind, "video") {
                return None;
            }
            let path = resolver.path(&id, record)?;
            Some((path, record.and_then(crate::footage::interpretation), still))
        })
        .collect();
    let lights: Vec<_> = std::thread::scope(|scope| {
        let workers: Vec<_> = clips
            .chunks(clips.len().div_ceil(4).max(1))
            .map(|clips| {
                scope.spawn(move || {
                    clips
                        .iter()
                        .filter_map(|(path, interpret, still)| match still {
                            true => still_light(path, interpret.as_ref()),
                            // A sequence read in place is taken at its first
                            // frame: each file is a whole still to open.
                            false => match native_sequence(path) {
                                Some(frames) => {
                                    still_light(&frames.file(frames.first), interpret.as_ref())
                                }
                                None => source_light(path, interpret.as_ref()),
                            },
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap_or_default())
            .collect()
    });
    let mut all_stated = true;
    let mut levels = (0, 0);
    for light in lights {
        if light.peak_nits > content.peak_nits {
            content.peak_nits = light.peak_nits;
            content.mastering = light.mastering;
        }
        match light.content_light {
            Some(c) => levels = (levels.0.max(c.max_cll), levels.1.max(c.max_fall)),
            None => all_stated = false,
        }
    }
    content.content_light = (all_stated && levels.0 > 0).then_some(ContentLight {
        max_cll: levels.0,
        max_fall: levels.1,
    });
    content
}

/// An HDR still's light, as it is drawn: the content peak of its tone map
/// (a gain map's headroom, a PQ still's stated peak, HLG's 1000 cd/m²).
/// `None` for SDR stills, a gain-map still read for its SDR base, and
/// unreadable files.
fn still_light(path: &Path, interp: Option<&Interpretation>) -> Option<SourceLight> {
    let facts = still_facts(path).ok()?;
    let none = Interpretation::default();
    let interp = interp.unwrap_or(&none);
    if facts.color.gain_map && interp.gain_map == Some(pm_media::image::Rendition::SdrBase) {
        return None;
    }
    let tone = still_reading(&facts, interp).ok()?.color.tone_map?;
    Some(SourceLight {
        peak_nits: tone.peak_nits,
        mastering: None,
        content_light: None,
    })
}

/// `None` for SDR sources and unreadable files.
fn source_light(path: &Path, interp: Option<&Interpretation>) -> Option<SourceLight> {
    static CACHE: StampCache<Option<VideoProbe>> = OnceLock::new();
    let video = per_stamp(&CACHE, path, || {
        pm_media::probe::probe(path).ok()?.probe.video
    })??;
    let none = Interpretation::default();
    // The movie of a sequence of SDR or scene-linear frames has no tone map,
    // and is no HDR source, as its frames are none.
    let tone = resolve_video(&video, interp.unwrap_or(&none)).tone_map?;
    match tone.transfer {
        Transfer::Pq | Transfer::Hlg => Some(SourceLight {
            peak_nits: tone.peak_nits,
            mastering: video.color.mastering.clone(),
            content_light: video.color.content_light,
        }),
        camera if pm_color::camera_log::is_log(camera) => Some(SourceLight {
            peak_nits: tone.peak_nits,
            mastering: None,
            content_light: None,
        }),
        _ => None,
    }
}

/// Y′CbCr planes to straight R′G′B′A in the stored encoding (no transfer or
/// primaries conversion), on the CPU: chroma upsampled with section 9's
/// filters at the given siting, then the matrix. For the consumers that
/// need packed samples (glTF textures; ColorSync conversions).
pub(crate) fn ycbcr_rgba(
    still: &pm_media::image::StillImage,
    color: &SourceColor,
) -> Result<Vec<f32>, String> {
    let f = &still.frame;
    let (w, h) = (f.format.width, f.format.height);
    let (ya, cc) = f.reference().map_err(|e| e.to_string())?;
    let factors = Factors::from_log2(f.format.log2_chroma_w, f.format.log2_chroma_h);
    let (cw, ch) = factors.chroma_size(w as u32, h as u32);
    let up = |k: usize| {
        let samples: Vec<f32> = cc.iter().map(|p| p[k]).collect();
        pm_color::chroma::upsample(
            &pm_color::chroma::Plane {
                width: cw,
                height: ch,
                samples: &samples,
            },
            w as u32,
            h as u32,
            factors,
            color.siting,
        )
    };
    let (cb, cr) = (up(0), up(1));
    let rgb_planes = f.format.layout == pm_media::frame::Layout::PlanarRgb;
    let matrix = Matrix::of(color.matrix);
    let mut out = Vec::with_capacity(w * h * 4);
    for i in 0..w * h {
        let (y, b, r) = (f64::from(ya[i][0]), f64::from(cb[i]), f64::from(cr[i]));
        let rgb = if rgb_planes {
            // G, B, R planes (matrix 0).
            [r, y, b]
        } else if color.matrix == MatrixCoefficients::Bt2020Cl {
            pm_color::ycbcr::bt2020_cl_to_rgb([y, b, r])
        } else {
            matrix
                .ok_or("an unsupported matrix")?
                .ycbcr_to_rgb([y, b, r])
        };
        out.extend_from_slice(&[rgb[0] as f32, rgb[1] as f32, rgb[2] as f32, ya[i][1]]);
    }
    Ok(out)
}

/// A Y′CbCr still as packed straight R′G′B′A in float with the same color
/// facts ([`ycbcr_rgba`]), for ColorSync's conversion.
fn packed(
    still: &pm_media::image::StillImage,
    color: &SourceColor,
    pool: &FramePool,
) -> Result<pm_media::image::StillImage, String> {
    let rgba = ycbcr_rgba(still, color)?;
    let (w, h) = (still.frame.format.width, still.frame.format.height);
    let frame = pm_media::image::pool_rgba(
        pool,
        w,
        h,
        pm_media::image::Rgba::F32(&rgba),
        false,
        32,
        format!("{} as R′G′B′A", still.frame.format.label),
    )
    .map_err(|e| e.to_string())?;
    Ok(pm_media::image::StillImage {
        frame,
        bit_depth: 32,
        float: true,
        color: pm_media::image::ImageColor {
            alpha: match still.color.alpha {
                AlphaMode::Opaque => AlphaMode::Opaque,
                a => a,
            },
            ..still.color.clone()
        },
        ..still.clone()
    })
}

/// `still` in linear Rec.709, through its own profile.
fn through_colorsync(
    mut still: pm_media::image::StillImage,
    color: &SourceColor,
    alpha: AlphaMode,
    pool: &FramePool,
) -> Result<pm_media::image::StillImage, String> {
    if still.frame.format.layout != pm_media::frame::Layout::Rgba {
        still = packed(&still, color, pool)?;
    }
    pm_media::image::imageio::convert_to_linear_srgb(&still, pool, alpha).map_err(|e| e.to_string())
}

/// The still at `path` as a file any machine opens to the same samples
/// ([`pm_media::image::opened`]), read as an asset with `interp` is; `None`
/// when every machine reads the file itself.
#[cfg(target_os = "macos")]
pub fn opened_still(path: &Path, interp: &Interpretation) -> Result<Option<Vec<u8>>, ProbeIssue> {
    use pm_media::image::{ImageColor, opened};
    let broken = |e: String| ProbeIssue::Unreadable(format!("{}: {e}", path.display()));
    probe_interpreted_image(path, interp)?;
    let pool = FramePool::new(0);
    let rendition = interp.gain_map.unwrap_or_default();
    let mut still = pm_media::image::read_with(path, &pool, rendition)
        .map_err(|e| broken(e.to_string()))?;
    let read = interpreted_image_color(&still, interp)?;
    if let Some(alpha) = read.colorsync {
        // Its depth stays the file's: it decides how the picture is stored.
        let (bit_depth, float) = (still.bit_depth, still.float);
        let linear = through_colorsync(still, &read.color, alpha, &pool).map_err(broken)?;
        still = pm_media::image::StillImage {
            bit_depth,
            float,
            color: ImageColor {
                converted: true,
                ..linear.color.clone()
            },
            ..linear
        };
    } else if !opened::needs_mac(path, &still).map_err(|e| broken(e.to_string()))? {
        return Ok(None);
    }
    opened::write(&still).map(Some).map_err(|e| broken(e.to_string()))
}

/// The shipped `sequencePlaybackTime`: select an available CFR slot
/// ([`pm_media::image::sequence::sequence_slot`], the rule a sequence's
/// files follow), clamp to its ends, then seek one millisecond inside it.
/// `rate` is Interpret Footage's frame rate, which replaces the sequence's
/// own. Container video instead selects directly from native source
/// timestamps.
pub fn sequence_playback_time(
    record: &pm_model::Node,
    time: f64,
    rate: Option<pm_time::Rate>,
) -> Option<f64> {
    use pm_eval::node;
    let sequence = node::member(Some(record), "imageSequence")?;
    let number =
        |name| node::member(Some(sequence), name).map(|v| node::js_value_opt(Some(v)).to_number());
    let (fps, frames) = (number("fps")?, number("frames")?);
    let fps = rate.map_or(fps, |r| r.to_f64());
    if !fps.is_finite()
        || !(1.0..=240.0).contains(&fps)
        || !frames.is_finite()
        || frames.fract() != 0.0
        || !(2.0..=9_007_199_254_740_991.0).contains(&frames)
    {
        return None;
    }
    let index = pm_media::image::sequence::sequence_slot(time, fps, frames as u64) as f64;
    Some(index / fps + 0.001)
}

/// Numbered/animated imports of earlier builds persist a WebM rendition,
/// even when their document format is GIF or PNG; a sequence's proxy or
/// optimized media is a QuickTime movie. An EBML header or a QuickTime atom
/// identifies the rendition independently of path extensions and original
/// metadata. The native video probe validates readability and indexability
/// before a valid rendition can use the video path.
pub fn sequence_rendition(path: &Path) -> Result<bool, String> {
    static CACHE: StampCache<Result<bool, String>> = OnceLock::new();
    per_stamp(&CACHE, path, || {
        use std::io::Read;
        let mut magic = [0; 12];
        let mut file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let read = file
            .read(&mut magic)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        // AVIF and HEIF stills are ISO files too: those are originals.
        let still = matches!(
            &magic[8..],
            b"avif"
                | b"avis"
                | b"mif1"
                | b"mif2"
                | b"msf1"
                | b"heic"
                | b"heix"
                | b"heim"
                | b"heis"
                | b"hevc"
                | b"hevx"
                | b"hevm"
                | b"hevs"
        );
        let quicktime = read == magic.len()
            && match &magic[4..8] {
                b"ftyp" => !still,
                atom => matches!(atom, b"moov" | b"mdat" | b"wide" | b"free"),
            };
        if magic[..4] == [0x1a, 0x45, 0xdf, 0xa3] || quicktime {
            MediaSource::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            return Ok(true);
        }
        // A readable original animation retains its parity gate. Broken
        // bytes are a named failure, not an unsupported sequence.
        pm_media::image::read(path, &FramePool::new(0))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(false)
    })
    .unwrap_or_else(|| Err(offline(path)))
}

/// The image sequence `path` reads in place (the manifest a sequence asset
/// retains, [`pm_media::image::sequence::Manifest`]), or None for any other
/// file. Its frames are stills: each is drawn through the still path at its
/// own depth, with its alpha, tags and profile.
pub fn native_sequence(path: &Path) -> Option<Arc<pm_media::image::sequence::Manifest>> {
    static CACHE: StampCache<Option<Arc<pm_media::image::sequence::Manifest>>> = OnceLock::new();
    per_stamp(&CACHE, path, || {
        pm_media::image::sequence::Manifest::read(path)
            .ok()
            .flatten()
            .map(Arc::new)
    })
    .flatten()
}

/// Whether a video file can be drawn: it opens and indexes and the renderer
/// has a reading for it ([`video_drawable`]). Every SDR, HDR, wide-gamut,
/// interlaced (bwdif, [`crate::footage::Timing`]), anamorphic and cropped
/// source goes through the one video path; docs/engine/video-parity.md.
///
/// Answers are kept per file stamp: capability routing asks at every
/// document revision, and opening a source indexes it.
pub fn probe_video(path: &Path) -> Result<(), String> {
    probe_video_issue(path).map_err(|issue| match issue {
        ProbeIssue::Unreadable(message) => message,
        ProbeIssue::Unsupported(Feature::Media(message)) => message,
        ProbeIssue::Unsupported(feature) => feature.to_string(),
    })
}

/// Typed video probe: corrupt/offline media is a media failure, not a
/// capability reason that could send a project to another renderer.
pub fn probe_video_issue(path: &Path) -> Result<(), ProbeIssue> {
    static CACHE: StampCache<Result<(), ProbeIssue>> = OnceLock::new();
    per_stamp(&CACHE, path, || {
        let src = MediaSource::open(path)
            .map_err(|e| ProbeIssue::Unreadable(format!("{}: {e}", path.display())))?;
        video_drawable(&src, &Interpretation::default())
            .map_err(|m| ProbeIssue::Unsupported(Feature::Media(m)))
    })
    .unwrap_or_else(|| Err(ProbeIssue::Unreadable(offline(path))))
}

/// Typed interpreted probe. Facts are kept per file stamp (path, size,
/// modification and change time, inode), independently
/// of changing interpretation overrides.
pub fn probe_interpreted_video_issue(
    path: &Path,
    interp: &Interpretation,
) -> Result<(), ProbeIssue> {
    static CACHE: StampCache<Result<Option<VideoProbe>, String>> = OnceLock::new();
    let video = per_stamp(&CACHE, path, || {
        MediaSource::open(path)
            .map(|src| src.probe.video.clone())
            .map_err(|e| format!("{}: {e}", path.display()))
    })
    .unwrap_or_else(|| Err(offline(path)))
    .map_err(ProbeIssue::Unreadable)?;
    video_probe_drawable(video.as_ref(), interp)
        .map_err(|m| ProbeIssue::Unsupported(Feature::Media(m)))
}

/// Whether the renderer can draw a video source as interpreted: every
/// reading except display rotations off the quarter turns and Dolby Vision
/// without a base layer other decoders can show.
pub fn video_drawable(src: &MediaSource, interp: &Interpretation) -> Result<(), String> {
    video_probe_drawable(src.probe.video.as_ref(), interp)
}

fn video_probe_drawable(video: Option<&VideoProbe>, interp: &Interpretation) -> Result<(), String> {
    let Some(v) = video else {
        return Err("no video stream".into());
    };
    let r = v.rotation.unwrap_or(0.0);
    if ((r / 90.0).round() * 90.0 - r).abs() > 0.01 {
        return Err(format!("a display rotation of {r}°"));
    }
    if let Some(HdrFormat::DolbyVision {
        base_compatibility: 0,
        profile,
        ..
    }) = v.color.hdr
    {
        return Err(format!(
            "Dolby Vision profile {profile} (no base layer other decoders show)"
        ));
    }
    let reading = resolve_video(v, interp);
    if reading.primaries.value == Primaries::Unspecified {
        return Err("unknown color primaries".into());
    }
    Ok(())
}

/// How a video frame's code values become colour: the probe's reading
/// ([`pm_media::probe::color::video_reading`], the table the source monitor
/// shares), Interpret Footage's overrides, or the host's per-file override.
/// Every surface (playback, pause, scrub, thumbnails, export) reads a frame
/// this way. `hdr_light` keeps PQ and HLG whole for an HDR project.
fn video_color(
    v: &VideoProbe,
    reading: &pm_media::interpret::VideoReading,
    interp: &Interpretation,
    override_color: Option<ColorDescription>,
    has_alpha: bool,
    sequence: bool,
    hdr_light: bool,
) -> SourceColor {
    // The file's reading is the source monitor's (`frame_reading`, with its
    // image-sequence rule); Interpret Footage members replace their fields,
    // and the host's per-file override replaces it all.
    let mut file = interp.file_color(&v.color, &v.codec.codec, sequence);
    // A proxy or optimized copy reads as its original does.
    if let Some(original) = interp.original {
        file.primaries = original.primaries;
        file.transfer = original.transfer;
        if let Some(matrix) = original.matrix {
            file.matrix = matrix;
        }
    }
    let mut desc = reading.color;
    if interp.transfer.is_none() {
        desc.transfer = file.transfer;
    }
    if interp.matrix.is_none() {
        desc.matrix = file.matrix;
    }
    if interp.primaries.is_none() {
        desc.primaries = file.primaries;
    }
    let desc = override_color.unwrap_or(desc);
    SourceColor {
        unorm8: interp.electron_color
            && interp.primaries.is_none()
            && interp.transfer.is_none()
            && interp.matrix.is_none()
            && desc.primaries == Primaries::Bt709
            && desc.transfer == Transfer::DisplayE,
        transfer: desc.transfer,
        primaries: desc.primaries,
        matrix: desc.matrix,
        siting: desc.siting,
        alpha: match (has_alpha, desc.alpha) {
            (false, _) => AlphaMode::Opaque,
            (true, AlphaMode::Opaque) if interp.alpha.is_none() => AlphaMode::Straight,
            (true, other) => other,
        },
        tone_map: pm_media::interpret::video_tone_map(&v.color, desc.transfer, interp)
            .filter(|_| !hdr_light),
        chromaticities: None,
        power: None,
    }
}

const fn is_hdr_signal(transfer: Transfer) -> bool {
    matches!(transfer, Transfer::Pq | Transfer::Hlg)
}

/// Sources whose light goes past SDR white: stored in float at every depth.
const fn extended_light(transfer: Transfer) -> bool {
    is_hdr_signal(transfer) || pm_color::camera_log::is_log(transfer)
}

/// Choose an exact box footprint while keeping at least the draw's density.
fn video_preview_size(mut size: (u32, u32), needed: (u32, u32)) -> (u32, u32) {
    while size.0 % 2 == 0
        && size.1 % 2 == 0
        && size.0 / 2 >= needed.0.max(1)
        && size.1 / 2 >= needed.1.max(1)
    {
        size = (size.0 / 2, size.1 / 2);
    }
    size
}

/// The texture format a converted video frame is stored in: the project's
/// working format, and never below half float for deeper-than-8-bit or HDR
/// sources, so 10-bit codes and light above white are not cut to 8 bits.
fn video_storage(precision: Precision, bits: u8, hdr: bool) -> wgpu::TextureFormat {
    match precision {
        Precision::Unorm8 if bits > 8 || hdr => working_format(Precision::Float16),
        p => working_format(p),
    }
}

/// The source pass parameters for a source.
fn source_uniform(
    color: &SourceColor,
    working: WorkingEncoding,
    precision: Precision,
    chroma: Option<(Factors, u32, u32)>,
) -> SourceUniform {
    // HDR signals are tone mapped for an SDR target (section 9); an HDR
    // project's sources carry no tone map and keep their light.
    let tone = color
        .tone_map
        .filter(|t| matches!(t.transfer, Transfer::Pq | Transfer::Hlg));
    // A camera log source in an SDR project takes its tone map (Apple's look
    // for Apple Log, else perceptual, or the method chosen for it) after the
    // curve and the primaries.
    let log_tone = color
        .tone_map
        .filter(|t| pm_color::camera_log::is_log(t.transfer) && color.transfer == t.transfer);
    let transfer = match (color.transfer, tone) {
        (_, Some(t)) if t.transfer == Transfer::Pq => 5,
        (_, Some(_)) => 6,
        _ if color.power.is_some() => 7,
        (Transfer::DisplayE, _) => 0,
        (Transfer::Bt1886, _) => 1,
        (Transfer::SceneReferredBt709, _) => 2,
        (Transfer::Linear, _) => 3,
        (Transfer::Gamma22, _) => 4,
        (Transfer::Log100, _) => 8,
        (Transfer::Log316, _) => 9,
        // No tone map: an HDR project keeps BT.2100 light.
        (Transfer::Pq, None) => 5,
        (Transfer::Hlg, None) => 6,
        (camera, _) => pm_color::camera_log::shader_curve(camera).expect("a camera log curve"),
    };
    // The source's primaries to Rec.709 in linear light: after the tone
    // map for HDR, after the transfer for SDR.
    let chromaticities = color
        .chromaticities
        .map(|c| pm_color::primaries::Chromaticities {
            r: [c[0], c[1]],
            g: [c[2], c[3]],
            b: [c[4], c[5]],
            w: [c[6], c[7]],
        });
    let primaries = match &chromaticities {
        Some(c) => pm_color::primaries::conversion_from(c, Primaries::Bt709),
        None => pm_color::primaries::conversion(
            if color.primaries == Primaries::Unspecified {
                Primaries::Bt709
            } else {
                color.primaries
            },
            Primaries::Bt709,
        ),
    }
    .unwrap_or([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
    let hdr_signal = matches!(transfer, 5 | 6);
    let convert_primaries = !hdr_signal
        && (chromaticities.is_some()
            || color.primaries != Primaries::Bt709 && color.primaries != Primaries::Unspecified);
    let identity = transfer == 0 && working == WorkingEncoding::Standard && !convert_primaries;
    let plan = source_plan(color.alpha, identity);
    let matte = match color.alpha {
        AlphaMode::PremultipliedWithColor { matte } => {
            [matte[0] as f32, matte[1] as f32, matte[2] as f32, 0.0]
        }
        _ => [0.0; 4],
    };
    let mut u = SourceUniform {
        a: [
            u32::from(chroma.is_some()),
            transfer,
            u32::from(working == WorkingEncoding::LinearLight),
            shader_code(plan),
        ],
        c: [
            0,
            0,
            u32::from(precision == Precision::Float16) | (u32::from(color.unorm8) << 1),
            u32::from(convert_primaries),
        ],
        matte,
        hdr: [
            tone.or(log_tone).map_or(0.0, |t| t.peak_nits as f32),
            if color.matrix == MatrixCoefficients::Bt2020Cl {
                1.0
            } else {
                0.0
            },
            color.power.unwrap_or(1.0),
            if tone.is_none() { 1.0 } else { 0.0 },
        ],
        // The tone mapping chosen for an HDR or Apple Log source in an SDR
        // project, its Highlight Desaturation (the Color Space Transform's
        // default), and whether it applies to a camera log.
        tone: [
            tone.or(log_tone).map_or(1.0, |t| t.method as f32),
            15.0,
            if log_tone.is_some() { 1.0 } else { 0.0 },
            0.0,
        ],
        ..Default::default()
    };
    // Primaries columns (the matrix is row-major).
    for (j, column) in u.p.iter_mut().enumerate() {
        *column = [
            primaries[0][j] as f32,
            primaries[1][j] as f32,
            primaries[2][j] as f32,
            0.0,
        ];
    }
    if let Some((factors, cw, ch)) = chroma {
        let (fh, fv) = filters(factors);
        let code = |f: Filter| match f {
            Filter::None => 0,
            Filter::Linear => 1,
            Filter::CatmullRom => 2,
        };
        let (ox, oy) = sample_origin(color.siting, factors);
        u.b = [factors.x, factors.y, code(fh), code(fv)];
        u.c[0] = cw;
        u.c[1] = ch;
        u.origin = [ox as f32, oy as f32, 0.0, 0.0];
        let m = Matrix::of(color.matrix).unwrap_or(Matrix::BT709);
        for (column, c) in u.m.iter_mut().zip(m.to_rgb_columns()) {
            *column = [c[0], c[1], c[2], 0.0];
        }
    }
    u
}

enum SourcePlanes<'a> {
    Normalized(&'a Normalized),
    ProgressiveYuv(&'a ImportedFrame, [f32; 5]),
}

#[allow(clippy::too_many_arguments)]
fn convert_format_scaled(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &Pipelines,
    encoder: &mut wgpu::CommandEncoder,
    uniforms: &mut crate::exec::UniformPool,
    planes: SourcePlanes<'_>,
    color: &SourceColor,
    working: WorkingEncoding,
    precision: Precision,
    factors: Factors,
    reuse: Option<Target>,
    format: wgpu::TextureFormat,
    still_chroma: bool,
    packed: Option<&pm_media::frame::PixelFormat>,
    size: Option<(u32, u32)>,
) -> Target {
    let (luma, chroma, cr, codes) = match planes {
        SourcePlanes::Normalized(Normalized::Rgb { rgba }) => (rgba, None, None, None),
        SourcePlanes::Normalized(Normalized::YCbCr { luma, chroma }) => {
            (luma, Some(chroma), None, None)
        }
        SourcePlanes::ProgressiveYuv(frame, codes) => (
            &frame.textures[0],
            Some(&frame.textures[1]),
            frame.textures.get(2),
            Some(codes),
        ),
    };
    let chroma_info = chroma.map(|t| (factors, t.width(), t.height()));
    let (w, h) = size.unwrap_or((luma.width(), luma.height()));
    let out = reuse
        .filter(|t| t.width() == w && t.height() == h && t.format() == format)
        .unwrap_or_else(|| {
            Target::new(
                device,
                "pm source",
                w,
                h,
                format,
                pm_gpu::target::working_usage(),
            )
        });
    let mut uniform = source_uniform(color, working, precision, chroma_info);
    if let Some([max, y_off, y_div, c_off, c_div]) = codes {
        uniform.a[0] = if cr.is_some() { 4 } else { 3 };
        uniform.codes = [max, y_off, y_div, c_off];
        uniform.chroma_divisor[0] = c_div;
    }
    if let Some(packed) = packed {
        // Packed stills normalize in this same pass. m0 is otherwise unused
        // for RGB; preserve the decode-in shader's exact code-value arithmetic.
        let n = packed.norm();
        uniform.a[0] = 2;
        let max = match packed.planes[0].format {
            pm_media::frame::PlaneFormat::Rgba8 => 255.0,
            pm_media::frame::PlaneFormat::Rgba16 => 65535.0,
            _ => 0.0,
        };
        uniform.m[0] = [max, n.y_off as f32, n.y_div as f32, n.a_div as f32];
    }
    if still_chroma && chroma_info.is_some() {
        // Reconstruct original AVIF stills with the full Lanczos-3 source
        // filter. Video keeps its separately qualified playback kernel.
        uniform.b[2] = if factors.x > 1 { 3 } else { 0 };
        uniform.b[3] = if factors.y > 1 { 3 } else { 0 };
    }
    if format != working_format(Precision::Float16) {
        // Only half-float storage rounds through f16; any other format
        // stores the f32 conversion directly.
        uniform.c[2] &= !1;
    }
    dispatch_source(
        device, queue, pipelines, encoder, uniforms, &out, luma, chroma, cr, &uniform,
    );
    out
}

#[allow(clippy::too_many_arguments)]
fn dispatch_source(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    pipelines: &Pipelines,
    encoder: &mut wgpu::CommandEncoder,
    uniforms: &mut crate::exec::UniformPool,
    out: &Target,
    luma: &wgpu::Texture,
    chroma: Option<&wgpu::Texture>,
    cr: Option<&wgpu::Texture>,
    uniform: &SourceUniform,
) {
    let (buffer, offset) = uniforms.put(device, bytes_of(uniform));
    uniforms.flush(queue);
    let luma_view = luma.create_view(&Default::default());
    // RGB never samples the chroma binding (source_uniform sets kind=0).
    // Both bindings accept an unfilterable float texture, so reuse its view.
    let chroma_view =
        chroma.map_or_else(|| luma_view.clone(), |c| c.create_view(&Default::default()));
    let cr_view = cr.map_or_else(|| luma_view.clone(), |c| c.create_view(&Default::default()));
    let pipeline = pipelines.source(out.format(), uniform);
    let layout = pipeline.get_bind_group_layout(0);
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("pm source"),
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&luma_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&chroma_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &buffer,
                    offset,
                    size: std::num::NonZeroU64::new(size_of::<SourceUniform>() as u64),
                }),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&out.view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(&cr_view),
            },
        ],
    });
    let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some("pm source"),
        timestamp_writes: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, &bind, &[]);
    pass.dispatch_workgroups(out.width().div_ceil(8), out.height().div_ceil(8), 1);
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ImageKey {
    path: PathBuf,
    len: u64,
    modified: u128,
    precision: u8,
    /// The interpretation it was converted with (empty: none).
    reading: String,
    /// Converted textures hold working values: linear light differs.
    linear: bool,
    /// HDR light kept (an HDR project) rather than tone mapped.
    hdr_light: bool,
    edge: Option<u32>,
}

impl ImageKey {
    fn with_edge(&self, edge: Option<u32>) -> Self {
        Self {
            edge,
            ..self.clone()
        }
    }
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct FrameKey {
    path: PathBuf,
    frame: usize,
    /// The second field (field-rate deinterlacing).
    second: bool,
    precision: u8,
    export: bool,
    /// The interpretation the frame was converted with (a digest).
    reading: u64,
    linear: bool,
    hdr_light: bool,
    preview: Option<(u32, u32)>,
}

struct Still {
    target: Target,
    opaque: bool,
}

struct ConvertedFrame {
    target: Target,
    opaque: bool,
    revision: u64,
    entry_epoch: u64,
}

fn reusable_video_target(target: &Target, w: u32, h: u32, format: wgpu::TextureFormat) -> bool {
    target.width() == w
        && target.height() == h
        && target.format() == format
        && target.texture.mip_level_count() == 1
        && target
            .texture
            .usage()
            .contains(pm_gpu::target::working_usage())
}

/// The frame cache of a renderer without a lease share: export jobs,
/// headless renders, and the viewer before the host grants a lease.
pub const DEFAULT_FRAME_CACHE: usize = 64 << 20;

/// The video frame cache's and the still look-ahead's parts of one decoded
/// frame allowance. Reserve a still share only after a still was requested;
/// video can use the idle reservation without increasing their total.
fn still_share(lease: MediaLease, look_ahead: bool, wanted: bool) -> (MediaLease, usize) {
    let stills = if !wanted {
        0
    } else if look_ahead {
        lease.frame_cache / 2
    } else {
        stills::MAX_READY_BYTES.min(lease.frame_cache / 2)
    };
    (
        MediaLease {
            frame_cache: lease.frame_cache - stills,
            ..lease
        },
        stills,
    )
}

/// Media state kept across frames: decoded and converted stills, video
/// sources and sessions, and a working set of converted video frames.
pub struct MediaCache {
    pool: FramePool,
    service: Arc<DecodeService>,
    lease: Mutex<MediaLease>,
    idle_media: bool,
    /// A playing frame reads stills ahead: the still look-ahead holds half
    /// of the decoded frame allowance ([`still_share`]).
    look_ahead: bool,
    /// Sequence files found unreadable as they were drawn ([`MediaCache::landed`]).
    unreadable: u64,
    /// Consecutive reads of each sequence file that it changed during.
    unstable: HashMap<PathBuf, u32>,
    background: Option<prewarm::BackgroundPrepare>,
    /// Display frames decode on workers (docs/engine/scrub.md); export
    /// frames decode here, on the caller's thread.
    viewer: ViewerDecode,
    /// Scrub frames: a video whose exact frame is not decoded yet shows
    /// the nearest decoded frame while it decodes ([`Want::Scrub`]).
    pub scrub: bool,
    /// Frames while playing: until this instant a render may wait for exact
    /// frames, then video layers take stand-ins ([`Want::Playback`]).
    pub playback: Option<std::time::Instant>,
    /// The frame (presented index in its source) of each video layer drawn
    /// with a stand-in since the list was reset (0 for a still drawn from
    /// an earlier picture of it).
    pub stand_ins: Vec<usize>,
    /// A still or cold video layer of this frame was not ready
    /// ([`MediaFailure::Pending`]).
    pub(crate) media_pending: bool,
    /// What says the frame being drawn is superseded (viewer frames).
    pub(crate) interrupt: Option<Interrupt>,
    /// Converted video frames no longer in the keyed cache. Their reads
    /// are submitted, so their storage can be overwritten on this queue.
    free_frames: Vec<Target>,
    importer: Option<DecodeImporter>,
    images: BTreeMap<ImageKey, Still>,
    image_seen: BTreeMap<ImageKey, u64>,
    image_budget: u64,
    /// When set, `flush()` defers image eviction until the enclosing batch of
    /// sibling renders (e.g., multiple live Studio material captures for one
    /// parent frame) finishes, so an earlier source never evicts a later
    /// sibling's stills from the previous frame.
    image_batch_start: Option<u64>,
    applied_video_lease: Option<MediaLease>,
    /// Critical memory pressure: after a frame is submitted its stills too
    /// go down to the budget ([`Self::flush`]).
    image_pressure: bool,
    /// The stills the last frame read, in bytes, when they alone exceeded
    /// the budget, and that budget: an over-budget frame.
    image_over: Option<(u64, u64)>,
    frame_budget: u64,
    /// Stills at the view's resolution (ImageIO's filtered thumbnail).
    pub(crate) preview_media: bool,
    /// Video frames converted at the view's resolution.
    pub(crate) preview_video: bool,
    pub(crate) draw_density: Option<(u32, u32)>,
    /// The next video is under a picture that hides it: its frames keep
    /// decoding, so that it is there when it shows, and are not converted.
    pub(crate) hidden: bool,
    /// Stills decoded ahead of the playhead ([`Self::prepare_image`]).
    stills: stills::StillPrefetch,
    /// Recent still requests: the two-second look-ahead has time to reach
    /// its image, then an unused reservation returns to video.
    still_prepared_at: Option<std::time::Instant>,
    /// Open video sources with the file's size and modification time when
    /// opened: a file replaced at the same path is reopened.
    sources: BTreeMap<PathBuf, ((u64, u128), Arc<MediaSource>)>,
    source_seen: BTreeMap<PathBuf, std::time::Instant>,
    frames: BTreeMap<FrameKey, ConvertedFrame>,
    pub(crate) frame_epoch: u64,
    submitted_frame_epoch: u64,
    /// Display streams read by recent frames. Background preparation must
    /// not seek their pooled decoder ahead of the playing picture.
    video_seen: HashMap<(PathBuf, u64), u64>,
    /// The last presented frame asked of each source while scrubbing
    /// (PM_FIX_WAIT_STEP).
    scrub_last: BTreeMap<PathBuf, usize>,
    next_texture_revision: u64,
    /// "Interpret Footage" overrides by file (section 9, per-source
    /// interpretation): the color reading replaces the probe's.
    interpretations: BTreeMap<PathBuf, ColorDescription>,
    /// bwdif on normalized planes (interlaced sources), made on first use.
    deinterlacer: Option<Deinterlacer>,
    /// The display geometry pass (clean aperture, rotation), made on first use.
    orient: Option<Orient>,
    /// Reusable uniform buffer pool for `dispatch_source` conversions.
    source_uniforms: crate::exec::UniformPool,
    /// Bytes of converted textures held (stills and frames).
    pub bytes: u64,
    /// The render's project keeps BT.2100 light: PQ and HLG sources are not
    /// tone mapped at input ([`pm_protocol::color::ColorMode::Hdr`]).
    pub(crate) hdr_light: bool,
}

/// A media failure while preparing a frame.
#[derive(Debug, Clone)]
pub enum MediaFailure {
    Unsupported(Feature),
    Failed(String),
    /// A still or cold video layer whose decode outlasted the frame's wait,
    /// with no earlier picture of it to show: the frame is held
    /// ([`crate::RenderError::MediaPending`]) and drawn again when it lands.
    Pending,
}

/// How long an exact frame (paused, a capture) waits for a still the
/// prefetch worker is decoding before it is held and drawn again when the
/// decode lands: longer than a playing frame's budget, short enough that a
/// read that stalls never holds the one render thread.
const EXACT_STILL_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// The frame being drawn is superseded once this counter moves past the
/// value it was armed at (a seek, a new revision, its viewer closing).
pub type Interrupt = (Arc<std::sync::atomic::AtomicU64>, u64);

impl MediaCache {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> MediaCache {
        // Every renderer starts with a small frame cache (export jobs and
        // headless renders read their frames once). The viewer's renderer
        // takes its share of the engine's lease through
        // [`MediaCache::apply_lease`] (docs/engine/scrub.md, "Memory").
        let service = Arc::new(DecodeService::new(ServiceConfig {
            cache_bytes: DEFAULT_FRAME_CACHE,
            ..ServiceConfig::default()
        }));
        MediaCache {
            pool: FramePool::new(8 << 20),
            viewer: ViewerDecode::new(service.clone()),
            service,
            lease: Mutex::new(MediaLease {
                frame_cache: DEFAULT_FRAME_CACHE,
                decoders: 32 << 20,
            }),
            idle_media: false,
            look_ahead: false,
            unreadable: 0,
            unstable: HashMap::new(),
            background: None,
            scrub: false,
            playback: None,
            stand_ins: Vec::new(),
            media_pending: false,
            interrupt: None,
            free_frames: Vec::new(),
            importer: DecodeImporter::new(device, queue).ok(),
            images: BTreeMap::new(),
            image_seen: BTreeMap::new(),
            image_budget: 48 << 20,
            image_batch_start: None,
            applied_video_lease: None,
            image_pressure: false,
            image_over: None,
            frame_budget: 24 << 20,
            preview_media: false,
            preview_video: false,
            draw_density: None,
            hidden: false,
            stills: Default::default(),
            still_prepared_at: None,
            sources: BTreeMap::new(),
            source_seen: BTreeMap::new(),
            frames: BTreeMap::new(),
            frame_epoch: 0,
            submitted_frame_epoch: 0,
            video_seen: HashMap::new(),
            scrub_last: BTreeMap::new(),
            next_texture_revision: 0,
            interpretations: BTreeMap::new(),
            deinterlacer: None,
            orient: None,
            source_uniforms: Default::default(),
            bytes: 0,
            hdr_light: false,
        }
    }

    /// The working texture of a still, read with the asset's Interpret
    /// Footage overrides when it has any: the native-depth samples
    /// ([`pm_media::image::read`]) converted in float by the source pass
    /// ([`still_reading`]), premultiplied, oriented as the file says, and
    /// stored at the project's precision but never below half float for a
    /// deep or HDR still. Every still consumer reads this one path.
    #[allow(clippy::too_many_arguments)]
    pub fn image(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipelines: &Pipelines,
        encoder: &mut wgpu::CommandEncoder,
        path: &Path,
        working: WorkingEncoding,
        precision: Precision,
        interpret: Option<&Interpretation>,
    ) -> Result<Target, MediaFailure> {
        self.image_scaled(
            device, queue, pipelines, encoder, path, working, precision, interpret, None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn image_scaled(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipelines: &Pipelines,
        encoder: &mut wgpu::CommandEncoder,
        path: &Path,
        working: WorkingEncoding,
        precision: Precision,
        interpret: Option<&Interpretation>,
        edge: Option<u32>,
    ) -> Result<Target, MediaFailure> {
        self.note_image_request();
        let (len, modified) = stamp(path)
            .ok_or_else(|| MediaFailure::Failed(format!("{} is offline", path.display())))?;
        let ask = stills::StillAsk::of(edge, interpret);
        let ask = ask.normalized(still_facts_at(path, (len, modified)).as_ref());
        let mut key = ImageKey {
            path: path.to_path_buf(),
            len,
            modified,
            precision: precision as u8,
            reading: interpret.map(|i| format!("{i:?}")).unwrap_or_default(),
            linear: working == WorkingEncoding::LinearLight,
            hdr_light: self.hdr_light,
            edge: ask.edge,
        };
        if let Some((found, target)) = self.cached_image(&key) {
            let (found, target) = (found.clone(), target.clone());
            self.image_seen.insert(found, self.frame_epoch);
            pm_perf::bump(pm_perf::Counter::MediaCacheHits);
            return Ok(target);
        }
        pm_perf::bump(pm_perf::Counter::MediaCacheMisses);
        let _span = pm_perf::Span::new(pm_perf::Counter::ImageMicros);
        #[cfg(test)]
        if FAIL_DECODE.with(|f| f.get()) {
            return Err(MediaFailure::Failed(format!(
                "{}: test decode failure",
                path.display()
            )));
        }
        let issue = |i: ProbeIssue| match i {
            ProbeIssue::Unsupported(f) => MediaFailure::Unsupported(f),
            ProbeIssue::Unreadable(m) => MediaFailure::Failed(m),
        };
        let failed =
            |e: pm_media::MediaError| MediaFailure::Failed(format!("{}: {e}", path.display()));
        let none = Interpretation::default();
        let interp = interpret.unwrap_or(&none);
        // A worker decoding this still now (a playing sequence's next file)
        // finishes sooner than a second decode started beside it; before the
        // probe, whose first read of a file is a decode too. A playing frame
        // waits until its deadline, a scrubbed one not at all, an exact one a
        // little longer unless it is superseded.
        let now = std::time::Instant::now();
        let (until, stand_in) = match self.playback {
            Some(deadline) => (deadline, true),
            None if self.scrub => (now, true),
            None => (now + EXACT_STILL_WAIT, false),
        };
        let interrupt = self.interrupt.clone();
        let cancelled = move || {
            interrupt
                .as_ref()
                .is_some_and(|(at, armed)| at.load(std::sync::atomic::Ordering::Acquire) != *armed)
        };
        if self
            .stills
            .wait_for_decoding(path, (len, modified), ask, until, &cancelled)
            == stills::Waited::Pending
        {
            // What it has: an earlier picture of this still (another size,
            // the file before it changed), as video stands in.
            if stand_in && let Some(t) = self.earlier_picture(&key) {
                self.stand_ins.push(0);
                return Ok(t);
            }
            self.media_pending = true;
            return Err(MediaFailure::Pending);
        }
        // A still seen for the first time is decoded once: for large 8-bit
        // sRGB PNG/JPEG previews, probe the header and decode only the
        // requested thumbnail instead of decoding the full-res image twice.
        let mut whole = None;
        let mut fast_preview = None;
        if known_still_facts(path).is_none() {
            pm_perf::bump(pm_perf::Counter::StillDecodes);
            if let Some((preview_still, edge)) = try_preview_first(path, &self.pool, ask) {
                fast_preview = Some((preview_still, Some(edge)));
            } else {
                whole = pm_media::image::read(path, &self.pool).ok();
                let _ = still_facts_from(path, whole.as_ref());
                // The facts are the default reading's; a still read for its
                // SDR base is decoded as such below.
                whole = whole.filter(|_| ask.rendition == pm_media::image::Rendition::default());
            }
        }
        probe_interpreted_image(path, interp).map_err(issue)?;
        let facts = still_facts(path).map_err(issue)?;
        let preview = facts.preview_edge(ask);
        // The key records what was decoded, including a worker's larger
        // preview or a fallback to the original if thumbnailing fails.
        let (mut still, decoded_edge) = match fast_preview
            .or_else(|| self.stills.take(path, (len, modified), ask, preview))
        {
            Some(decoded) => decoded,
            None => {
                let thumbnail = preview.and_then(|edge| {
                    pm_media::image::imageio::read_preview(path, &self.pool, edge)
                        .ok()
                        .map(|still| (still, Some(edge)))
                });
                match (thumbnail, whole) {
                    (Some(decoded), _) => decoded,
                    (None, Some(whole)) => (whole, None),
                    (None, None) => {
                        pm_perf::bump(pm_perf::Counter::StillDecodes);
                        let still = pm_media::image::read_with(path, &self.pool, ask.rendition)
                            .map_err(failed)?;
                        (still, None)
                    }
                }
            }
        };
        key.edge = decoded_edge;
        let mut read = interpreted_image_color(&still, interp).map_err(issue)?;
        if self.hdr_light {
            read.color.tone_map = None;
        }
        let deep = still.float || still.bit_depth > 8 || extended_light(read.color.transfer);
        if let Some(alpha) = read.colorsync {
            still = through_colorsync(still, &read.color, alpha, &self.pool)
                .map_err(MediaFailure::Failed)?;
        }
        let importer = self.importer.as_ref().ok_or_else(|| {
            MediaFailure::Failed("the device cannot import decoded frames".into())
        })?;
        let imported = importer
            .import(&still.frame)
            .map_err(|e| MediaFailure::Failed(e.to_string()))?;
        let packed = (still.frame.format.layout == pm_media::frame::Layout::Rgba)
            .then_some(still.frame.format.as_ref());
        let normalized = if packed.is_some() {
            Normalized::Rgb {
                rgba: imported.textures[0].clone(),
            }
        } else {
            importer
                .normalize(queue, encoder, &imported)
                .map_err(|e| MediaFailure::Failed(e.to_string()))?
        };
        // Standard stores sRGB code values in UNORM (an sRGB GPU view
        // would decode them a second time). Opaque identity conversion is
        // lossless for these 8-bit sources; wide/linear/HDR stay in float.
        let compact = decoded_edge.is_some()
            && !deep
            && working == WorkingEncoding::Standard
            && read.color.primaries == Primaries::Bt709
            && read.color.transfer == Transfer::DisplayE
            && read.color.alpha == AlphaMode::Opaque
            && read.colorsync.is_none();
        let format = if compact {
            wgpu::TextureFormat::Rgba8Unorm
        } else {
            video_storage(precision, if deep { 16 } else { 8 }, false)
        };
        let mut target = convert_format_scaled(
            device,
            queue,
            pipelines,
            encoder,
            &mut self.source_uniforms,
            SourcePlanes::Normalized(&normalized),
            &read.color,
            working,
            precision,
            Factors::from_log2(
                still.frame.format.log2_chroma_w,
                still.frame.format.log2_chroma_h,
            ),
            Some(Target::with_mips(
                device,
                "pm still source",
                still.frame.format.width as u32,
                still.frame.format.height as u32,
                format,
                pm_gpu::target::working_usage(),
            )),
            format,
            true,
            packed,
            None,
        );
        // The normalization is scratch. Reuse it for the next source only
        // after these reads; the queue preserves command order.
        if packed.is_none() {
            importer.recycle(normalized);
        }
        // The decoded pixels must outlive the commands reading them; the
        // imported textures hold the frame until wgpu releases them.
        drop(imported);
        if !still.oriented {
            let orient = self.orient.get_or_insert_with(|| Orient::new(device));
            target = orient.run(
                device,
                queue,
                encoder,
                &target,
                Geometry::exif(still.orientation),
                format,
                true,
            );
        }
        pipelines
            .resample
            .fill_mips(device, encoder, &target.texture);
        // Older versions of the same file are dropped. This version's other
        // sizes and readings stay: one still drawn at two sizes in a frame
        // (two layers, or a preview and an exact read) would otherwise drop
        // each other's texture and be decoded again for every frame.
        // (Dropped, not destroyed: a frame being recorded may still use it.)
        self.images.retain(|k, _| {
            k.path != key.path
                || (k.len == key.len && k.modified == key.modified)
                || k.precision != key.precision
                || k.linear != key.linear
                || k.hdr_light != key.hdr_light
        });
        self.image_seen.insert(key.clone(), self.frame_epoch);
        self.images.insert(
            key,
            Still {
                target: target.clone(),
                opaque: read.color.alpha == AlphaMode::Opaque,
            },
        );
        // While the frame draws, the frame before's stills stay: it draws
        // its newest still first (the top layer), and pushing them out here
        // decoded again the ones it reads next. Those it did not read again
        // go once it is submitted ([`Self::flush`]). During a multi-capture
        // batch, defer eviction until the batch ends so sibling captures never
        // evict each other's stills mid-frame.
        if self.image_batch_start.is_none() {
            self.evict_images(self.frame_epoch.saturating_sub(1));
        }
        if self.look_ahead && self.image_bytes() > self.image_budget {
            self.apply_shares();
        }
        Ok(target)
    }

    fn cached_image(&self, key: &ImageKey) -> Option<(&ImageKey, &Target)> {
        self.images
            .get_key_value(key)
            .or_else(|| {
                key.edge?;
                let full = key.with_edge(None);
                self.images.get_key_value(&full).or_else(|| {
                    self.images
                        .range(key..=&key.with_edge(Some(u32::MAX)))
                        .next()
                })
            })
            .map(|(key, still)| (key, &still.target))
    }

    /// A converted picture of the same file read the same way as `key`, at
    /// another size or of the file before it changed: the largest.
    fn earlier_picture(&self, key: &ImageKey) -> Option<Target> {
        self.images
            .iter()
            .filter(|(k, _)| {
                k.path == key.path
                    && k.precision == key.precision
                    && k.reading == key.reading
                    && k.linear == key.linear
                    && k.hdr_light == key.hdr_light
            })
            .max_by_key(|(k, _)| {
                (
                    (k.len, k.modified) == (key.len, key.modified),
                    k.edge.unwrap_or(u32::MAX),
                )
            })
            .map(|(_, still)| still.target.clone())
    }

    /// A still of the frame about to be drawn whose decode an earlier frame
    /// gave up on and which has no earlier picture to stand in (or a frame
    /// that may not show one): the frame is held before any of it is drawn.
    pub(crate) fn still_held(&mut self, path: &Path) -> bool {
        let Some(stamp) = stamp(path) else {
            return false;
        };
        if !self.stills.pending(path, stamp) {
            return false;
        }
        let stands_in = self.playback.is_some() || self.scrub;
        !(stands_in && self.images.keys().any(|k| k.path == path))
    }

    /// Decodes the still at `path` on a worker when no converted texture of
    /// it is cached, so the frame that first draws it does not (see
    /// `media/stills.rs`). `edge` is the edge its draw reads it at
    /// (`exec::source_edge`): a viewer frame's still is decoded as a preview
    /// of that size, never whole (the decode a preview exists to avoid).
    pub(crate) fn prepare_image(
        &mut self,
        path: &Path,
        edge: Option<u32>,
        interpret: Option<&Interpretation>,
    ) {
        let Some(stamp) = stamp(path) else {
            return;
        };
        let ask = stills::StillAsk::of(edge.filter(|_| self.preview_media), interpret)
            .normalized(still_facts_at(path, stamp).as_ref());
        let reading = interpret.map(|i| format!("{i:?}")).unwrap_or_default();
        if self.images.keys().any(|k| {
            k.path == path
                && (k.len, k.modified) == stamp
                && k.reading == reading
                && stills::covers_edge(k.edge, ask.edge)
        }) {
            return;
        }
        self.note_image_request();
        self.stills.request(path, stamp, ask, &self.pool);
    }

    fn note_image_request(&mut self) {
        let was_idle = self.still_prepared_at.is_none();
        self.still_prepared_at = Some(std::time::Instant::now());
        if was_idle {
            // Recall the video's loan before decoding or uploading an image.
            self.apply_shares();
        }
    }

    /// Waits for the stills asked for ahead (headless tests and performance
    /// runs; a frame never waits).
    pub(crate) fn wait_for_stills(&mut self) {
        self.stills.settle();
    }

    /// Drops the converted texture of `path` at `precision` and `working`
    /// without overrides (a consumer that keeps its own copy, as 3D maps do).
    pub(crate) fn release_image(
        &mut self,
        path: &Path,
        precision: Precision,
        working: WorkingEncoding,
    ) {
        self.images.retain(|k, _| {
            k.path != path
                || k.precision != precision as u8
                || k.linear != (working == WorkingEncoding::LinearLight)
                || !k.reading.is_empty()
        });
        self.recount();
    }

    fn source(&mut self, path: &Path) -> Result<Arc<MediaSource>, MediaFailure> {
        self.source_seen
            .insert(path.to_path_buf(), std::time::Instant::now());
        self.drain_prepared();
        let stamp = stamp(path)
            .ok_or_else(|| MediaFailure::Failed(format!("{} is offline", path.display())))?;
        match self.sources.get(path) {
            Some((s, src)) if *s == stamp => return Ok(src.clone()),
            Some(_) => {
                // Replaced on disk: drop the stale index and frames.
                if let Some((_, old)) = self.sources.remove(path) {
                    self.viewer.release(Some(old.id));
                    self.service.release(None, Some(old.id));
                }
                self.frames.retain(|k, _| k.path != path);
                self.recount();
            }
            None => {}
        }
        let src = MediaSource::open(path)
            .map_err(|e| MediaFailure::Failed(format!("{}: {e}", path.display())))?;
        self.sources
            .insert(path.to_path_buf(), (stamp, src.clone()));
        Ok(src)
    }

    /// Display dimensions of an already converted source texture. Crop and
    /// rotation are in the texture; pixel aspect remains a presentation scale.
    /// Uses the source just decoded, without another file stat or probe.
    pub(crate) fn source_display_size(
        &self,
        path: &Path,
        interpret: Option<&Interpretation>,
        size: (u32, u32),
    ) -> (f64, f64) {
        let Some((_, source)) = self.sources.get(path) else {
            return (size.0 as f64, size.1 as f64);
        };
        let Some(video) = source.probe.video.as_ref() else {
            return (size.0 as f64, size.1 as f64);
        };
        let reading = resolve_video(video, interpret.unwrap_or(&Interpretation::default()));
        let (n, d) = reading.pixel_aspect.value;
        let ratio = n as f64 / d as f64;
        if reading.quarter_turns() % 2 == 1 {
            (size.0 as f64, (size.1 as f64 * ratio).round().max(1.0))
        } else {
            ((size.0 as f64 * ratio).round().max(1.0), size.1 as f64)
        }
    }

    /// The working texture of the video picture showing at `seconds` (source
    /// time), or `None` before the first frame: the frame section 5 rule 7
    /// selects (or the conformed rate's frame), deinterlaced to the field
    /// or frame rate the composition needs (section 13), converted with the
    /// source's reading (the probe and section 9's defaults, `interpret`'s
    /// overrides), tone mapped when HDR, and cropped and rotated for
    /// display.
    #[allow(clippy::too_many_arguments)]
    pub fn video(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipelines: &Pipelines,
        encoder: &mut wgpu::CommandEncoder,
        path: &Path,
        instance: u64,
        seconds: f64,
        export: bool,
        working: WorkingEncoding,
        precision: Precision,
        interpret: Option<&Interpretation>,
        composition: pm_time::Rate,
        sequence: bool,
    ) -> Result<Option<Target>, MediaFailure> {
        self.video_inner(
            device,
            queue,
            pipelines,
            encoder,
            path,
            instance,
            seconds,
            export,
            working,
            precision,
            interpret,
            Some(composition),
            sequence,
        )
    }

    /// Source-only conversion has no composition cadence: select all source
    /// fields.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn source_video(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipelines: &Pipelines,
        encoder: &mut wgpu::CommandEncoder,
        path: &Path,
        instance: u64,
        seconds: f64,
        working: WorkingEncoding,
        precision: Precision,
        interpret: Option<&Interpretation>,
        sequence: bool,
    ) -> Result<Option<Target>, MediaFailure> {
        self.video_inner(
            device,
            queue,
            pipelines,
            encoder,
            path,
            instance,
            seconds,
            true,
            working,
            precision,
            interpret,
            None,
            sequence,
        )
    }

    fn cached_video_frame(&mut self, key: &FrameKey) -> Option<Target> {
        let frame = self.frames.get_mut(key)?;
        frame.entry_epoch = self.frame_epoch;
        pm_perf::bump(pm_perf::Counter::MediaCacheHits);
        Some(frame.target.clone())
    }

    fn take_video_target(
        &mut self,
        key: &FrameKey,
        w: u32,
        h: u32,
        format: wgpu::TextureFormat,
    ) -> Option<Target> {
        let matches = |target: &Target| reusable_video_target(target, w, h, format);
        if let Some(i) = self.free_frames.iter().position(matches) {
            return Some(self.free_frames.swap_remove(i));
        }
        // The earlier commands were submitted on this queue. All reads in
        // this frame still need their original texels, even when two layers
        // use different timestamps of the same file.
        let replaced = self
            .frames
            .iter()
            .filter(|(_, frame)| {
                frame.entry_epoch < self.frame_epoch
                    && frame.entry_epoch <= self.submitted_frame_epoch
                    && matches(&frame.target)
            })
            .min_by_key(|(old, frame)| (old.path != key.path, frame.entry_epoch))
            .map(|(old, _)| old.clone())?;
        self.frames.remove(&replaced).map(|frame| frame.target)
    }

    #[allow(clippy::too_many_arguments)]
    fn video_inner(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipelines: &Pipelines,
        encoder: &mut wgpu::CommandEncoder,
        path: &Path,
        instance: u64,
        seconds: f64,
        export: bool,
        working: WorkingEncoding,
        precision: Precision,
        interpret: Option<&Interpretation>,
        composition: Option<pm_time::Rate>,
        sequence: bool,
    ) -> Result<Option<Target>, MediaFailure> {
        let src = self.source(path)?;
        if !export {
            if self.playback.is_some() {
                self.service.note_active_display(src.id, instance);
            } else {
                self.service.note_display(src.id, instance);
            }
            self.video_seen
                .insert((path.to_path_buf(), instance), self.frame_epoch);
        }
        let none = Interpretation::default();
        let interp = interpret.unwrap_or(&none);
        video_drawable(&src, interp).map_err(|m| MediaFailure::Unsupported(Feature::Media(m)))?;
        let v = src
            .probe
            .video
            .as_ref()
            .ok_or_else(|| MediaFailure::Failed("no video stream".into()))?;
        let reading = resolve_video(v, interp);
        let timing = match composition {
            Some(rate) => Timing::new(&src, &reading, rate),
            None => Timing::source(&reading),
        };
        let ticks = (seconds * pm_time::TICKS_PER_SECOND as f64).round() as i64;
        let Some(Pick { frame: n, second }) = timing.pick(&src, ticks) else {
            return Ok(None);
        };
        let override_color = self.interpretations.get(path).copied();
        let reading_key = {
            use std::fmt::Write as _;
            use std::hash::Hasher;
            struct HashWriter<'a>(&'a mut std::collections::hash_map::DefaultHasher);
            impl std::fmt::Write for HashWriter<'_> {
                fn write_str(&mut self, s: &str) -> std::fmt::Result {
                    self.0.write(s.as_bytes());
                    Ok(())
                }
            }
            let mut h = std::collections::hash_map::DefaultHasher::new();
            let _ = write!(
                HashWriter(&mut h),
                "{interp:?}{composition:?}{sequence}{override_color:?}"
            );
            h.finish()
        };
        let preview = if self.preview_video
            && !export
            && Geometry::of(&reading, (v.width, v.height)).is_identity()
            && !timing.deinterlaced()
        {
            self.draw_density
                .map(|needed| video_preview_size((v.width, v.height), needed))
        } else {
            None
        };
        let hdr_light = self.hdr_light;
        let key_of = |frame: usize| FrameKey {
            path: path.to_path_buf(),
            frame,
            second,
            precision: precision as u8,
            export,
            reading: reading_key,
            linear: working == WorkingEncoding::LinearLight,
            hdr_light,
            preview,
        };
        // A converted source frame (e.g. a paused redraw or a held frame).
        if let Some(target) = self.cached_video_frame(&key_of(n)) {
            return Ok(Some(target));
        }
        // Export frames, and deinterlaced frames (the current frame and its
        // neighbors: random access includes neighboring fields), decode on
        // this thread; other display frames come from the scrub workers.
        // Both decode the same pixels: one decoder policy serves playback,
        // pause, scrub and export.
        let deinterlaced = timing.deinterlaced();
        // A frame of the file that does not read: named by the file, its
        // time and why (`UnreadFrame`); only corrupt data is called damaged.
        // A cancelled read stays a plain failure.
        let damaged = |e: &pm_media::MediaError| {
            if matches!(e, pm_media::MediaError::Cancelled) {
                return MediaFailure::Failed(e.to_string());
            }
            MediaFailure::Failed(
                crate::UnreadFrame {
                    file: path.to_path_buf(),
                    seconds: Some(seconds),
                    cause: crate::ReadCause::of(e),
                    reason: e.to_string(),
                }
                .message(),
            )
        };
        let (n, frame, fields) = if export || deinterlaced {
            let purpose = if export {
                DecodePurpose::Export
            } else {
                DecodePurpose::Display
            };
            let mut session = self
                .service
                .session(&src, instance, purpose)
                .map_err(|e| MediaFailure::Failed(e.to_string()))?;
            if deinterlaced {
                let f = session.fields(n).map_err(|e| damaged(&e))?;
                (n, f.cur.clone(), Some(f))
            } else {
                let f = session.frame(n).map_err(|e| damaged(&e))?;
                (n, f, None)
            }
        } else {
            let want = match self.playback {
                Some(deadline) => {
                    Want::Playback(deadline.saturating_duration_since(std::time::Instant::now()))
                }
                // PM_FIX_SCRUB_WAIT_MS: a drag waits this long for the exact
                // frame before a stand-in, as playback does.
                None if self.scrub => {
                    // PM_FIX_WAIT_STEP: wait only for a frame that continues
                    // the drag's run (one or two frames on); a jump stands in.
                    let step = self.scrub_last.insert(path.to_path_buf(), n);
                    let continues = step.is_some_and(|last| n > last && n - last <= 2);
                    let video2 = pm_media::decode::diag::video2();
                    let gated =
                        video2 || pm_media::decode::diag::knob("PM_FIX_WAIT_STEP") == Some(1);
                    match pm_media::decode::diag::knob("PM_FIX_SCRUB_WAIT_MS")
                        .or(video2.then_some(8))
                    {
                        Some(ms) if ms > 0 && (!gated || continues) => {
                            Want::Playback(std::time::Duration::from_millis(ms))
                        }
                        _ => Want::Scrub,
                    }
                }
                None => Want::Exact,
            };
            let Some(fetched) = self
                .viewer
                .fetch_ready(&src, instance, n, want)
                .map_err(|e| MediaFailure::Failed(e.to_string()))?
            else {
                // The cold layer has not landed yet: hold this frame rather
                // than presenting a picture without the video layer (which
                // flashes black at a cut between two video strips).
                self.media_pending = true;
                return Err(MediaFailure::Pending);
            };
            if !fetched.exact {
                self.stand_ins.push(fetched.shown);
            }
            (fetched.shown, fetched.frame, None)
        };
        // A stand-in may be the frame converted last.
        let key = key_of(n);
        if let Some(target) = self.cached_video_frame(&key) {
            return Ok(Some(target));
        }
        if self.hidden {
            return Ok(None);
        }
        pm_perf::bump(pm_perf::Counter::MediaCacheMisses);
        let color = video_color(
            v,
            &reading,
            interp,
            override_color,
            frame.format.has_alpha(),
            sequence,
            self.hdr_light,
        );
        if self.deinterlacer.is_none() && fields.is_some() {
            self.deinterlacer = Some(Deinterlacer::new(device));
        }
        let preview = key.preview;
        // Only preview conversions have a distinct cache key. A regular
        // viewer frame must keep the same precision as its export.
        let compact = preview.is_some() && precision != Precision::Float32
            && frame.format.bits <= 8
            && !self.hdr_light
            && working == WorkingEncoding::Standard
            && color.primaries == Primaries::Bt709
            && !extended_light(color.transfer);
        let format = if compact {
            wgpu::TextureFormat::Rgba8Unorm
        } else {
            video_storage(precision, frame.format.bits, extended_light(color.transfer))
        };
        let factors = Factors::from_log2(frame.format.log2_chroma_w, frame.format.log2_chroma_h);
        // A converted frame retired by an earlier render (its reads are
        // submitted) is overwritten instead of allocating another.
        let native = (frame.format.width as u32, frame.format.height as u32);
        let (w, h) = preview.map_or(native, |needed| video_preview_size(native, needed));
        let reuse = if (self.playback.is_some() || self.scrub)
            && !export
            && Geometry::of(&reading, (w, h)).is_identity()
        {
            self.take_video_target(&key, w, h, format)
        } else {
            None
        };
        let importer = self.importer.as_ref().ok_or_else(|| {
            MediaFailure::Failed("the device cannot import decoded frames".into())
        })?;
        let import = |f: &pm_media::frame::DecodedFrame| {
            importer
                .import(f)
                .map_err(|e| MediaFailure::Failed(e.to_string()))
        };
        let imported = import(&frame)?;
        // Interpret Footage's Range reads the codes; the frame's own range
        // (the decoder's fact, shared with other readers) stays as it is.
        // The reading is part of this frame's key (`reading_key`).
        let range = interp.range.unwrap_or(frame.format.range);
        let mut held = vec![];
        // The importer's normalizations to hand back once recorded.
        let mut recycled = vec![];
        let codes = fields
            .is_none()
            .then(|| imported.progressive_yuv_codes(range))
            .flatten();
        let normalized = match &fields {
            Some(f) => {
                let prev = import(&f.prev)?;
                let next = import(&f.next)?;
                let norm = |i: &pm_gpu::decode_in::ImportedFrame, e: &mut wgpu::CommandEncoder| {
                    importer
                        .normalize_as(queue, e, i, range)
                        .map_err(|e| MediaFailure::Failed(e.to_string()))
                };
                let (np, nc, nn) = (
                    norm(&prev, encoder)?,
                    norm(&imported, encoder)?,
                    norm(&next, encoder)?,
                );
                held.push(prev);
                held.push(next);
                let pass = FieldPass::new(timing.fields.top_field_first(), second, f.first, f.last);
                let out = self
                    .deinterlacer
                    .as_ref()
                    .expect("made above")
                    .run(
                        queue,
                        encoder,
                        &np,
                        &nc,
                        &nn,
                        pass,
                        &CodeSpace::read_as(&frame.format, range),
                    )
                    .map_err(|e| MediaFailure::Failed(e.to_string()))?;
                recycled.extend([np, nc, nn]);
                Some(out)
            }
            None if codes.is_some() => None,
            // Only the source pass reads it, by texel: luma without alpha
            // goes to R32Float (the same loaded values; bwdif above keeps
            // RGBA32Float).
            None => Some(
                importer
                    .normalize_luma_as(queue, encoder, &imported, range)
                    .map_err(|e| MediaFailure::Failed(e.to_string()))?,
            ),
        };
        let converted = convert_format_scaled(
            device,
            queue,
            pipelines,
            encoder,
            &mut self.source_uniforms,
            match codes {
                Some(codes) => SourcePlanes::ProgressiveYuv(&imported, codes),
                None => SourcePlanes::Normalized(normalized.as_ref().expect("normalized above")),
            },
            &color,
            working,
            precision,
            factors,
            reuse,
            format,
            false,
            None,
            Some((w, h)),
        );
        if fields.is_none()
            && let Some(normalized) = normalized
        {
            importer.recycle(normalized);
        }
        for n in recycled {
            importer.recycle(n);
        }
        let geometry = Geometry::of(&reading, (converted.width(), converted.height()));
        let target = if geometry.is_identity() {
            converted
        } else {
            let orient = self.orient.get_or_insert_with(|| Orient::new(device));
            orient.run(
                device,
                queue,
                encoder,
                &converted,
                geometry,
                working_format(precision),
                false,
            )
        };
        drop(imported);
        drop(held);
        self.next_texture_revision += 1;
        self.frames.insert(
            key,
            ConvertedFrame {
                target: target.clone(),
                opaque: color.alpha == AlphaMode::Opaque,
                revision: self.next_texture_revision,
                entry_epoch: self.frame_epoch,
            },
        );
        self.recount();
        Ok(Some(target))
    }

    /// Reads `path` with `color` instead of the probe's interpretation (or
    /// restores the probe's with `None`). Converted frames of the file are
    /// dropped.
    pub fn interpret(&mut self, path: &Path, color: Option<ColorDescription>) {
        match color {
            Some(c) => {
                self.interpretations.insert(path.to_path_buf(), c);
            }
            None => {
                self.interpretations.remove(path);
            }
        }
        self.frames.retain(|k, _| k.path != path);
        self.recount();
    }

    /// The coded size of a video file's frames.
    pub fn video_size(&mut self, path: &Path) -> Result<(u32, u32), MediaFailure> {
        let src = self.source(path)?;
        let v = src
            .probe
            .video
            .as_ref()
            .ok_or_else(|| MediaFailure::Failed("no video stream".into()))?;
        Ok((v.width, v.height))
    }

    /// The color reading of a video file: an override, or the probe's.
    pub fn video_color(&mut self, path: &Path) -> Result<ColorDescription, MediaFailure> {
        if let Some(c) = self.interpretations.get(path) {
            return Ok(*c);
        }
        Ok(self.source(path)?.color)
    }

    /// What the stills of a cut coming up may take past their part of the
    /// decoded frame allowance.
    pub fn set_still_room(&mut self, bytes: usize) {
        self.stills.set_room(bytes);
    }
    /// Drops the stills decoded ahead and not asked for since `at`.
    pub fn keep_stills_since(&mut self, at: std::time::Instant) {
        self.stills.keep_since(at);
    }
    /// Critical memory pressure ([`Self::flush`]).
    pub fn set_image_pressure(&mut self, critical: bool) {
        self.image_pressure = critical;
    }

    /// The last frame's stills alone exceeded the image budget: their bytes
    /// and the budget. Never trimmed below while the frame drew them.
    pub fn image_over_budget(&self) -> Option<(u64, u64)> {
        self.image_over
    }

    /// Decoded stills the prefetch workers hold for frames to come (counted
    /// with the decoded frames in [`Self::media_usage`]).
    pub fn still_prefetch_bytes(&self) -> u64 {
        self.stills.held() as u64
    }

    /// Whether a still kept here is in `texture`.
    pub(crate) fn holds_image(&self, texture: &wgpu::Texture) -> bool {
        self.images
            .values()
            .any(|still| still.target.texture == *texture)
    }

    /// Drops the stills read whole (not at a view's size). A viewer's
    /// settled paused frame reads them as an export does and keeps none of
    /// them after it: held, large originals cost gigabytes.
    pub fn release_whole_images(&mut self) {
        self.images.retain(|key, _| key.edge.is_some());
        self.image_seen.retain(|key, _| key.edge.is_some());
        self.recount();
    }

    pub(crate) fn begin_image_batch(&mut self) {
        if self.image_batch_start.is_none() {
            self.image_batch_start = Some(self.frame_epoch.saturating_add(1));
        }
    }

    pub(crate) fn end_image_batch(&mut self) {
        if let Some(start) = self.image_batch_start.take() {
            let floor = if self.image_pressure {
                u64::MAX
            } else {
                start.min(self.frame_epoch)
            };
            self.evict_images(floor);
            self.recount();
        }
    }

    /// Keeps the stills within `budget`, oldest first. What the last frame
    /// drawn read stays whatever the budget: a still whose texture alone is
    /// larger than the budget (a full-size read on a 3D plane) was dropped
    /// as soon as it was cached and decoded again for every frame. The
    /// frame before it keeps its stills while there is room. A budget of
    /// zero (a viewer at rest, memory pressure) releases everything.
    pub fn trim_images(&mut self, budget: u64) {
        self.image_budget = budget;
        if budget == 0 {
            self.stills.clear();
        }
        self.evict_images(if budget == 0 {
            u64::MAX
        } else {
            self.frame_epoch
        });
        if self.look_ahead && !self.idle_media {
            self.apply_shares();
        }
    }

    /// Evicts stills last read before frame `floor`, oldest first, until
    /// the budget holds.
    fn evict_images(&mut self, floor: u64) {
        let budget = self.effective_image_budget();
        self.image_seen
            .retain(|key, _| self.images.contains_key(key));
        while self.image_bytes() > budget {
            let Some(key) = self
                .image_seen
                .iter()
                .filter(|(_, at)| **at < floor)
                .min_by_key(|(_, at)| **at)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.images.remove(&key);
            self.image_seen.remove(&key);
        }
        self.recount();
    }

    pub fn trim_frames(&mut self, budget: u64) {
        self.frame_budget = budget;
        // The frames the last render read stay (the next frame of a drag
        // draws the same clip frame, only moved; a 6K source's one frame is
        // larger than the whole budget), unless memory is critically short:
        // what one frame draws is the bound, and idle release drops them.
        let keep = (!self.image_pressure).then_some(self.frame_epoch);
        let mut bytes = self.frame_bytes();
        while bytes > budget {
            if let Some(target) = self.free_frames.pop() {
                bytes -= target.bytes();
                continue;
            }
            let Some(key) = self
                .frames
                .iter()
                .filter(|(_, frame)| Some(frame.entry_epoch) != keep)
                .min_by_key(|(_, frame)| frame.entry_epoch)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            bytes -= self
                .frames
                .remove(&key)
                .expect("selected above")
                .target
                .bytes();
        }
        self.recount();
    }

    pub fn image_bytes(&self) -> u64 {
        self.images.values().map(|still| still.target.bytes()).sum()
    }

    pub fn frame_bytes(&self) -> u64 {
        self.frames
            .values()
            .map(|frame| frame.target.bytes())
            .sum::<u64>()
            + self.free_frames.iter().map(Target::bytes).sum::<u64>()
    }

    /// A drag frame is drawing (PM_FIX_VIDEO2's scrub-only retention).
    pub(crate) fn note_scrub(&self) {
        self.service.note_scrub();
    }
    pub(crate) fn scrubbed_within(&self, within: std::time::Duration) -> bool {
        self.service.scrubbed_within(within)
    }
    pub(crate) fn clear_scrub_mark(&self) {
        self.service.clear_scrub_mark();
    }

    /// Bytes of converted textures held.
    fn recount(&mut self) {
        self.bytes = self
            .images
            .values()
            .map(|still| &still.target)
            .chain(self.frames.values().map(|frame| &frame.target))
            .chain(&self.free_frames)
            .map(Target::bytes)
            .sum();
    }

    /// Counts the stills at `paths` read since frame `epoch` as read by this
    /// one, whose number it returns: a copy of their pixels is drawn, and
    /// they are at hand when it no longer is.
    pub(crate) fn keep_stills<'a>(
        &mut self,
        paths: impl Iterator<Item = &'a Path>,
        epoch: u64,
    ) -> u64 {
        for path in paths {
            for (_, at) in self
                .image_seen
                .iter_mut()
                .filter(|(key, at)| key.path == path && **at >= epoch)
            {
                *at = self.frame_epoch;
            }
        }
        self.frame_epoch
    }

    /// Whether every texel of a converted frame or still is opaque.
    pub(crate) fn opaque(&self, texture: &wgpu::Texture) -> bool {
        self.frames
            .values()
            .any(|frame| frame.opaque && frame.target.texture == *texture)
            || self
                .images
                .values()
                .any(|image| image.opaque && image.target.texture == *texture)
    }

    /// The converted texels change only on a cache miss, including when a
    /// retired texture is overwritten. A repeated or held video frame keeps
    /// its revision, so downstream mip texels remain reusable.
    pub(crate) fn texture_revision(&self, texture: &wgpu::Texture) -> Option<u64> {
        self.frames
            .values()
            .find_map(|frame| (&frame.target.texture == texture).then_some(frame.revision))
    }

    /// Changes whenever a display frame a scrub asked for has decoded,
    /// whenever a sequence's file is found unreadable as it is drawn, and
    /// whenever a still a frame gave up waiting for lands.
    pub fn landed(&self) -> u64 {
        self.viewer.landed() + self.unreadable + self.stills.landed()
    }

    /// Forgets everything read of `path` (it changed while it was read):
    /// its converted textures and its facts at any stamp.
    pub(crate) fn forget_still(&mut self, path: &Path) {
        self.images.retain(|key, _| key.path != path);
        self.image_seen.retain(|key, _| key.path != path);
        if let Some(facts) = STILL_FACTS.get() {
            facts.lock().unwrap().retain(|(p, _, _), _| p != path);
        }
        self.recount();
    }

    /// Notes a read of sequence file `path` that it changed during (`true`)
    /// or not; answers how many such reads came in a row.
    pub(crate) fn unstable_read(&mut self, path: &Path, changed: bool) -> u32 {
        if !changed {
            self.unstable.remove(path);
            return 0;
        }
        let n = self.unstable.entry(path.to_path_buf()).or_default();
        *n += 1;
        *n
    }

    /// A sequence's file was found unreadable as it was drawn: the frame is
    /// a stand-in and is drawn again (with the file's card) once this lands.
    pub(crate) fn unreadable_found(&mut self) {
        self.unreadable += 1;
        self.stand_ins.push(0);
    }

    /// Tests: holds every still decode before it reads, until released
    /// (from any thread).
    #[cfg(test)]
    pub(crate) fn still_decode_gate(&self) -> impl Fn(bool) + Send + 'static {
        self.stills.decode_gate()
    }
    /// Tests: a prefetch worker is inside a decode.
    #[cfg(test)]
    pub(crate) fn still_decoding(&self) -> bool {
        self.stills.decoding()
    }

    /// The display decode workers' counters.
    pub fn scrub_stats(&self) -> ScrubStats {
        self.viewer.stats()
    }

    /// Applies the renderer's shares of the engine's lease to its decode
    /// service. The frame cache stays within its maximum; warm decoder
    /// references can borrow its unused capacity within the same combined
    /// allowance. A zero decoder share closes idle sessions.
    pub fn apply_lease(&mut self, lease: MediaLease) -> MediaUsage {
        *self.lease.lock().unwrap() = lease;
        self.apply_shares();
        if self.look_ahead {
            self.evict_images(self.frame_epoch);
        }
        self.media_usage()
    }

    /// An empty still-image cache can lend its reservation to playing video.
    /// A preparation or direct image request recalls it before admission.
    fn image_loan(&self, lease: MediaLease) -> usize {
        if self.look_ahead
            && self.images.is_empty()
            && self.still_prepared_at.is_none()
            && lease.frame_cache > 0
            && lease.decoders > 0
        {
            usize::try_from(self.image_budget).unwrap_or(usize::MAX)
        } else {
            0
        }
    }

    /// Video can lend only unoccupied bytes. The configured lease is the
    /// original grant, independent of the service's currently reduced cap.
    fn video_loan(&self, lease: MediaLease) -> usize {
        if !self.look_ahead || self.idle_media || self.image_pressure || self.image_budget == 0 {
            return 0;
        }
        let usage = self.service.usage();
        lease
            .frame_cache
            .saturating_add(lease.decoders)
            .saturating_sub(usage.frame_cache.saturating_add(usage.decoders))
    }

    fn effective_image_budget(&self) -> u64 {
        let lease = *self.lease.lock().unwrap();
        let stills = self.stills.limit().max(self.stills.charged());
        self.image_budget
            .saturating_add(self.video_loan(lease).saturating_sub(stills) as u64)
    }

    /// Reserve every borrowed byte against the video service's cap so that
    /// background video and still workers cannot both spend it.
    fn apply_shares(&mut self) -> MediaUsage {
        let lease = *self.lease.lock().unwrap();
        let loan = self.video_loan(lease);
        let mut video = lease;
        video.frame_cache = video.frame_cache.saturating_add(self.image_loan(lease));
        let (mut video, base_stills) =
            still_share(video, self.look_ahead, self.still_prepared_at.is_some());
        let images = (self.image_bytes().saturating_sub(self.image_budget) as usize)
            .min(loan.saturating_sub(base_stills));
        let stills = if base_stills == 0 {
            0
        } else {
            // Leave room for the next video frames while a clip is active.
            let divisor = if self.reads_video() { 4 } else { 2 };
            base_stills.max(loan.saturating_sub(images) / divisor)
        };
        if stills <= self.stills.limit() {
            self.stills.set_limit(stills);
        }
        let extra = stills
            .max(self.stills.charged())
            .saturating_sub(base_stills)
            .saturating_add(images);
        // Keep the core video-frame share available first. Leave some
        // decoder capacity so a new video can become active at the cut.
        let from_decoders = extra.min(video.decoders / 2);
        video.decoders -= from_decoders;
        let from_frames = (extra - from_decoders).min(video.frame_cache);
        video.frame_cache -= from_frames;
        video.decoders = video
            .decoders
            .saturating_sub(extra - from_decoders - from_frames);
        if self.applied_video_lease != Some(video) {
            self.service.apply_lease(video);
            self.applied_video_lease = Some(video);
        }
        if stills > self.stills.limit() {
            self.stills.set_limit(stills);
        }
        self.media_usage()
    }

    /// Whether recent frames read video for display (`video_seen`): the
    /// playing picture has a decoder working set to keep.
    pub fn reads_video(&self) -> bool {
        !self.video_seen.is_empty()
    }

    /// What the decode service holds (frame cache, decoders, sessions),
    /// with the stills decoded ahead counted as frames.
    pub fn media_usage(&self) -> MediaUsage {
        let mut usage = self.service.usage();
        usage.frame_cache += self.stills.held();
        usage
    }

    /// Starts a frame; `look_ahead`: a playing frame that reads ahead.
    /// When play stops, the stills decoded ahead are given back.
    pub(crate) fn begin_frame(&mut self, look_ahead: bool) {
        if look_ahead != self.look_ahead {
            self.look_ahead = look_ahead;
            if !look_ahead {
                self.stills.clear();
                self.still_prepared_at = None;
            }
            if !self.idle_media {
                self.apply_shares();
            }
        }
        if self
            .still_prepared_at
            .is_some_and(|at| at.elapsed() >= std::time::Duration::from_secs(3))
        {
            self.stills.clear();
            self.still_prepared_at = None;
            self.apply_shares();
        }
        if self.idle_media {
            self.idle_media = false;
            self.apply_shares();
        }
        self.frame_epoch = self.frame_epoch.wrapping_add(1);
        self.media_pending = false;
        self.image_over = None;
        let frame = self.frame_epoch;
        self.frames.retain(|_, entry| {
            // A render that returned before submission may have recorded
            // the conversion without ever writing the texture.
            if entry.entry_epoch > self.submitted_frame_epoch {
                return false;
            }
            if frame.wrapping_sub(entry.entry_epoch) <= 30 {
                return true;
            }
            self.free_frames.push(entry.target.clone());
            false
        });
        // A layer instance that stopped showing its clip gives back the
        // decode worker it kept (with its frames), even while other
        // instances keep the source busy.
        let unseen_limit = if self.playback.is_some() { 4 } else { 30 };
        let gone: Vec<_> = self
            .video_seen
            .iter()
            .filter(|(_, seen)| frame.wrapping_sub(**seen) > unseen_limit)
            .map(|(key, _)| key.clone())
            .collect();
        for (path, instance) in gone {
            self.video_seen.remove(&(path.clone(), instance));
            if let Some((_, source)) = self.sources.get(&path) {
                self.viewer.release_instance(source.id, instance);
                self.service.release_display_instance(source.id, instance);
            }
        }
        self.recount();
    }

    /// A source snapshot's frame of the cache: what earlier snapshots and
    /// frames read gives way to it within the budget; the look-ahead state
    /// (a viewer playing on the same cache) is left as it is.
    pub(crate) fn begin_source_frame(&mut self) {
        self.begin_frame(self.look_ahead);
    }

    /// Closes the decoders [`Self::release_idle_frames_keeping`] kept.
    pub fn release_kept_decoders(&mut self) {
        self.service.release_kept();
        self.recount();
    }

    /// Decoders kept open for the clips under the paused playhead.
    pub fn kept_decoders(&self) -> usize {
        self.service.kept_sessions()
    }

    /// Queue-owned GPU references remain valid; this only drops cache handles.
    pub fn release_idle_frames(&mut self) {
        self.release_idle_frames_keeping(false);
    }

    /// [`Self::release_idle_frames`]; with `keep_decoders`, the decoder of
    /// each video the last frame drew (the clips under the paused playhead)
    /// stays open with its references only, no decoded frames, so Play
    /// continues its run. Drawing again, [`Self::release_kept_decoders`] or
    /// a project's release ends it.
    pub fn release_idle_frames_keeping(&mut self, keep_decoders: bool) {
        let keep: Vec<(u64, pm_media::decode::service::InstanceId)> = if keep_decoders {
            self.video_seen
                .iter()
                .filter(|(_, seen)| **seen == self.frame_epoch)
                .filter_map(|((path, instance), _)| {
                    self.sources.get(path).map(|(_, src)| (src.id, *instance))
                })
                .collect()
        } else {
            Vec::new()
        };
        self.stills.clear();
        self.still_prepared_at = None;
        self.stills.set_limit(0);
        self.frames.clear();
        self.free_frames.clear();
        self.video_seen.clear();
        self.service.set_active_display([]);
        self.viewer.release(None);
        if keep.is_empty() {
            self.service.release(None, None);
        }
        self.service.keep_idle(&keep);
        self.service.apply_lease(MediaLease {
            frame_cache: 0,
            decoders: 0,
        });
        self.applied_video_lease = None;
        self.idle_media = true;
        self.service.pool().trim(0);
        // The importer's reusable normalization textures go too (about
        // 150 MB for UHD); playing again allocates them on its first frame.
        if let Some(importer) = &self.importer {
            importer.release_free();
        }
        self.recount();
    }

    /// Drops idle converted still-image textures (reloaded on next frame if needed).
    pub fn clear_idle_images(&mut self) {
        self.images.clear();
        self.image_seen.clear();
        self.free_frames.clear();
        self.free_frames.shrink_to_fit();
        self.source_uniforms = Default::default();
        self.recount();
    }

    /// Plans and their two-second look-ahead touch wanted sources. Close
    /// decoders for clips no recent plan wants; retain only their cheap index.
    /// Also bounds simultaneously warm clip decoders (beyond the 4 most
    /// recently seen clips) so scrubbing across a 40-clip timeline does not
    /// pile up gigabytes of VideoToolbox/FFmpeg decoder surfaces. A clip on
    /// screen in this frame or the one before keeps its decoder however many
    /// play at once: closing it would open it again on the next frame.
    pub(crate) fn retire_cold_sessions(&mut self) {
        const MAX_WARM_SOURCES: usize = 4;
        let mut cold: Vec<PathBuf> = self
            .source_seen
            .iter()
            .filter(|(_, at)| at.elapsed() >= std::time::Duration::from_secs(3))
            .map(|(p, _)| p.clone())
            .collect();
        if self.source_seen.len().saturating_sub(cold.len()) > MAX_WARM_SOURCES {
            let shown: std::collections::HashSet<&PathBuf> = self
                .video_seen
                .iter()
                .filter(|(_, seen)| self.frame_epoch.wrapping_sub(**seen) <= 1)
                .map(|((path, _), _)| path)
                .collect();
            let mut recent: Vec<(&PathBuf, std::time::Instant)> = self
                .source_seen
                .iter()
                .filter(|(p, _)| !cold.contains(p))
                .map(|(p, at)| (p, *at))
                .collect();
            recent.sort_by_key(|(_, at)| *at);
            let excess = recent.len().saturating_sub(MAX_WARM_SOURCES);
            cold.extend(
                recent
                    .into_iter()
                    .filter(|(p, _)| !shown.contains(p))
                    .take(excess)
                    .map(|(p, _)| p.clone()),
            );
        }
        for path in cold {
            self.source_seen.remove(&path);
            if let Some((_, source)) = self.sources.get(&path) {
                self.viewer.release(Some(source.id));
                self.service.release(None, Some(source.id));
            }
        }
        self.viewer.prune();
    }

    /// After a render's commands are submitted: releases CoreVideo texture
    /// cache entries no longer in use, marks the converted frames safe for
    /// queue-ordered reuse, notes a frame whose own
    /// stills exceeded the image budget, and brings the stills back within
    /// the budget: the frame before's that this one did not read go first,
    /// and under critical memory pressure this frame's too (nothing is being
    /// drawn now; the submitted commands own what they read).
    pub fn flush(&mut self) {
        self.source_uniforms.reset();
        if let Some(i) = &self.importer {
            i.flush_cache();
        }
        let epoch = self.frame_epoch;
        let current: u64 = self
            .image_seen
            .iter()
            .filter(|(_, at)| **at == epoch)
            .filter_map(|(key, _)| self.images.get(key))
            .map(|still| still.target.bytes())
            .sum();
        let budget = self.effective_image_budget();
        self.image_over = (current > budget).then_some((current, budget));
        if self.image_batch_start.is_none() {
            self.evict_images(if self.image_pressure { u64::MAX } else { epoch });
        }
        self.submitted_frame_epoch = epoch;
        let active_instances = self
            .video_seen
            .iter()
            .filter(|(_, seen)| self.playback.is_some() && **seen == epoch)
            .filter_map(|((path, instance), _)| {
                self.sources
                    .get(path)
                    .map(|(_, source)| (source.id, *instance))
            });
        self.service.set_active_display(active_instances);
        if self.look_ahead && self.still_prepared_at.is_some() {
            self.apply_shares();
        }
        self.recount();
        if self.frame_bytes() > self.frame_budget {
            self.trim_frames(self.frame_budget);
        }
        if self.source_seen.len() > 2 {
            self.retire_cold_sessions();
            if let Some(i) = &self.importer {
                i.flush_cache();
            }
        }
    }
}

#[cfg(test)]
#[path = "media/source_storage_tests.rs"]
mod source_storage_tests;

#[cfg(test)]
mod still_share_tests {
    use super::*;

    #[test]
    fn an_empty_image_cache_lends_only_until_a_real_image_is_prepared() {
        let gpu = pm_gpu::Gpu::new("empty-image-cache-loan").unwrap();
        let mut media = MediaCache::new(&gpu.device, &gpu.queue);
        let lease = MediaLease {
            frame_cache: 64 << 10,
            decoders: 64 << 10,
        };
        let images = 8 << 20;
        media.trim_images(images);
        media.apply_lease(lease);
        media.begin_frame(true);
        assert_eq!(
            media.service.usage().cache.budget,
            lease.frame_cache + images as usize
        );
        let video = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/vp9-opus.webm");
        let source = media.source(&video).unwrap();
        {
            let mut session = media
                .service
                .session(&source, 7, pm_media::decode::DecodePurpose::Display)
                .unwrap();
            for n in 0..12 {
                session.frame(n).unwrap();
            }
        }
        let usage = media.media_usage();
        let base = lease.frame_cache + lease.decoders;
        assert!(
            usage.frame_cache + usage.decoders > base,
            "the video must use its loan: {usage:?}"
        );
        assert!(
            usage.frame_cache + usage.decoders <= base + images as usize,
            "{usage:?}"
        );

        let still = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/stills2/png-chrm-srgb-gama-8.png");
        media.prepare_image(&still, Some(64), None);
        assert!(media.service.usage().cache.budget <= lease.frame_cache / 2);
        media.wait_for_stills();
        assert!(media.stills.held() > 0);
        let usage = media.media_usage();
        assert!(
            usage.frame_cache + usage.decoders <= base,
            "recall before the image: {usage:?}"
        );
        assert_eq!(
            media.image_budget, images,
            "the total reservation did not grow"
        );

        media.still_prepared_at =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(4));
        media.begin_frame(true);
        assert_eq!(
            media.service.usage().cache.budget,
            lease.frame_cache + images as usize
        );
        media.begin_frame(false);
        assert_eq!(media.service.usage().cache.budget, lease.frame_cache);
    }

    #[test]
    fn video_borrows_an_idle_still_reservation_and_yields_before_the_image() {
        let gpu = pm_gpu::Gpu::new("still-reservation-loan").unwrap();
        let mut media = MediaCache::new(&gpu.device, &gpu.queue);
        media.trim_images(0);
        let lease = MediaLease {
            frame_cache: 8 << 20,
            decoders: 8 << 20,
        };
        media.begin_frame(true);
        media.apply_lease(lease);
        assert_eq!(media.service.usage().cache.budget, lease.frame_cache);
        assert_eq!(media.stills.limit(), 0);
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/stills2/png-chrm-srgb-gama-8.png");
        media.prepare_image(&path, Some(64), None);
        assert_eq!(media.service.usage().cache.budget, lease.frame_cache / 2);
        assert_eq!(media.stills.limit(), lease.frame_cache / 2);
        media.wait_for_stills();
        assert!(media.stills.held() > 0);
        assert!(media.media_usage().frame_cache <= lease.frame_cache);
        media.still_prepared_at =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(4));
        media.begin_frame(true);
        assert_eq!(media.stills.held(), 0);
        assert_eq!(media.stills.limit(), 0);
        assert_eq!(media.service.usage().cache.budget, lease.frame_cache);
    }

    /// The video frame cache and the stills decoded ahead share one
    /// decoded frame allowance: their parts sum to it, playing or not.
    #[test]
    fn stills_ahead_and_video_frames_share_one_allowance() {
        let lease = MediaLease {
            frame_cache: 512 << 20,
            decoders: 64 << 20,
        };
        for look_ahead in [false, true] {
            let (frames, stills) = still_share(lease, look_ahead, true);
            assert_eq!(frames.frame_cache + stills, lease.frame_cache);
            assert_eq!(frames.decoders, lease.decoders);
        }
        assert_eq!(still_share(lease, true, true).1, 256 << 20);
        assert_eq!(still_share(lease, false, true).1, stills::MAX_READY_BYTES);
        let none = MediaLease {
            frame_cache: 0,
            decoders: 0,
        };
        assert_eq!(still_share(none, true, true), (none, 0));
        assert_eq!(still_share(lease, true, false), (lease, 0));
        assert_eq!(still_share(lease, false, false), (lease, 0));
    }
}

#[cfg(test)]
mod stamp_frame_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn same_size_edits_with_restored_mtime_invalidate_retained_sources() {
        let dir =
            std::env::temp_dir().join(format!("pm-render-source-version-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        struct Clean(PathBuf);
        impl Drop for Clean {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _clean = Clean(dir.clone());
        let path = dir.join("source");
        std::fs::write(&path, b"one").unwrap();
        let before = stamp(&path).unwrap();
        let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
        // Linux stamps a change with the clock of its last tick: two writes
        // within one have the same time.
        #[cfg(target_os = "linux")]
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&path, b"two").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().modified().unwrap(),
            modified
        );
        assert_ne!(stamp(&path).unwrap(), before);
    }

    #[test]
    fn a_frame_reads_each_file_once_and_the_next_frame_reads_again() {
        let dir = std::env::temp_dir().join(format!("pm-render-stamps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        struct Clean(PathBuf);
        impl Drop for Clean {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _clean = Clean(dir.clone());
        let path = dir.join("a.png");
        std::fs::write(&path, b"one").unwrap();
        let first = stamp(&path).unwrap();
        let before = pm_perf::snapshot();
        {
            let _frame = StampFrame::begin();
            assert_eq!(stamp(&path), Some(first));
            // Changed during the frame: the frame keeps the state it read.
            std::fs::write(&path, b"three").unwrap();
            assert_eq!(stamp(&path), Some(first));
            {
                // A nested frame (a render inside a render) shares it.
                let _inner = StampFrame::begin();
                assert_eq!(stamp(&path), Some(first));
            }
            assert_eq!(stamp(&path), Some(first));
        }
        assert_eq!(pm_perf::snapshot().since(&before).get(pm_perf::Counter::FileStats), 1);
        // The next frame, and any read outside a frame, look again.
        let _frame = StampFrame::begin();
        assert_eq!(stamp(&path).map(|s| s.0), Some(5));
        drop(_frame);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(stamp(&path), None);
    }
}
