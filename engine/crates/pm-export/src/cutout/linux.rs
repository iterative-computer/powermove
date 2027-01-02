//! The part of a cutout that is the Mac's system's there ([`super::system`]):
//! the decoders every preview uses read the pictures, a model of the app's
//! finds the subject ([`set_finder`]), and `super::webm` writes the movie.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use pm_media::clip::Stamp;
use pm_media::decode::DecodePurpose;
use pm_media::decode::service::{DecodeService, MediaSource, ServiceConfig};
use pm_media::frame::{DecodedFrame, Layout, PlaneFormat, PlaneView};
use pm_media::image::{Rgba, pool_rgba};
use pm_media::interpret::Interpretation;
use pm_media::pool::FramePool;
use pm_protocol::color::MatrixCoefficients;
use pm_time::Tick;

pub(crate) use super::again::Writer;
use super::{Mask, Played, Subject, again::Part, fail, mask::upright};
use crate::{Error, par};

/// The width and height of the picture the model looks at.
pub const SIDE: usize = 1024;

/// What the model found.
pub struct Found {
    /// How much of each sample is the subject, [`SIDE`] × [`SIDE`].
    pub mask: Vec<u8>,
    /// How long the processor took to find it, when it had to.
    pub slow: Option<Duration>,
}

/// Looks for the subject in an upright picture of [`SIDE`] × [`SIDE`]: all
/// of its red, then green, then blue samples, 0 to 1. Its second argument
/// hears how far it is, 0 to 1, and says whether to stop: then None comes back.
pub type Look = Box<dyn FnMut(&[f32], &dyn Fn(f64) -> bool) -> Result<Option<Found>, String>>;

type Open = Box<dyn Fn() -> Result<Look, String> + Send + Sync>;
static FINDER: OnceLock<Open> = OnceLock::new();

/// From here on `open` opens what finds the subjects of this process's
/// cutouts, and what it opened is dropped when the cutout is done. Once only.
pub fn set_finder(open: impl Fn() -> Result<Look, String> + Send + Sync + 'static) {
    assert!(FINDER.set(Box::new(open)).is_ok(), "a finder was set before");
}

/// A time in the file or of the clip.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Time(pub Tick);

impl Time {
    pub fn at(seconds: f64) -> Self {
        Self(pm_time::ticks_from_seconds(seconds).unwrap_or_default())
    }

    pub fn of(at: Stamp) -> Self {
        let unit = pm_time::Rational::new(at.timebase[0], at.timebase[1]);
        Self(unit.map_or(0, |unit| pm_media::time::ticks_of(at.pts, unit)))
    }

    pub fn seconds(self) -> f64 {
        pm_time::seconds_from_ticks(self.0)
    }

    pub fn later(self, other: Self) -> Self {
        Self(self.0.max(other.0))
    }
}

impl std::ops::Add for Time {
    type Output = Self;
    fn add(self, other: Self) -> Self {
        Self(self.0 + other.0)
    }
}

impl std::ops::Sub for Time {
    type Output = Self;
    fn sub(self, other: Self) -> Self {
        Self(self.0 - other.0)
    }
}

pub(crate) type Frame = DecodedFrame;

/// The Mac lets go here of what its system leaves behind.
pub(crate) fn pooled<R>(work: impl FnOnce() -> R) -> R {
    work()
}

/// An opaque picture of `w` × `h`, each sample's R′G′B′ from `at`.
pub(crate) fn picture(w: usize, h: usize, at: impl Fn(usize) -> [u8; 3]) -> Result<Frame, Error> {
    let samples: Vec<u8> = (0..w * h).flat_map(|i| at(i).into_iter().chain([255])).collect();
    pool_rgba(&FramePool::new(0), w, h, Rgba::U8(&samples), false, 8, "picture".into())
        .map_err(|e| fail("finding the subject", e))
}

pub(crate) fn tried(_: Subject) -> &'static [Subject] {
    &[Subject::Object]
}

/// The video a cutout is made of.
pub(crate) struct Source {
    pub media: Arc<MediaSource>,
    pub played: Played,
    /// Pictures a second.
    pub rate: f64,
    /// How its pictures are turned to be upright, as EXIF counts it.
    pub turned: u32,
}

impl Source {
    pub fn open(path: &Path, interp: &Interpretation) -> Result<Self, Error> {
        let media = MediaSource::open(path).map_err(|e| fail("reading the video", e))?;
        let played = Played::of(&media.probe, interp)?;
        // The file counts its turn counterclockwise.
        let turn = media.probe.video.as_ref().and_then(|v| v.rotation).unwrap_or(0.0);
        let turned = match ((turn / 90.0).round() as i64).rem_euclid(4) {
            1 => 8,
            2 => 3,
            3 => 6,
            _ => 1,
        };
        Ok(Self { rate: media.rate().to_f64().max(1.0), played, turned, media })
    }

    /// The pictures that show between two times of the clip, or all of them.
    pub fn read(&self, range: Option<(f64, f64)>) -> Result<Reader, Error> {
        let index = &self.media.index;
        let time = |pts| Time::of(Stamp { pts, timebase: [index.timebase.num(), index.timebase.den()] });
        let times: Vec<Time> = index.frames.iter().map(|f| time(f.pts)).collect();
        let frames = match range {
            Some((from, to)) => {
                let at = |t: f64| times.partition_point(|&at| (at - self.played.origin).seconds() < t);
                let whole = to >= self.played.pictures - 1e-3;
                at(from + 1e-4).saturating_sub(1)..if whole { times.len() } else { at(to) }
            }
            None => 0..times.len(),
        };
        Ok(Reader {
            media: self.media.clone(),
            service: DecodeService::new(ServiceConfig { cache_bytes: 0, ..Default::default() }),
            times,
            frames,
        })
    }

    /// A new movie at `out` for frames like `frame`.
    pub fn write<'a>(&self, out: &'a Path, frame: &Frame, finder: &'a Finder) -> Result<Writer<'a>, Error> {
        Writer::new(out, self, frame, finder)
    }

    /// See [`tried`].
    pub fn subject(&self, _: Subject, _: (f64, f64), _: f64, _: &dyn Fn() -> bool) -> Result<Subject, Error> {
        Ok(Subject::Object)
    }
}

pub(crate) struct Reader {
    media: Arc<MediaSource>,
    service: DecodeService,
    times: Vec<Time>,
    frames: std::ops::Range<usize>,
}

impl Reader {
    /// The next picture and its time.
    pub fn next(&mut self) -> Result<Option<(Frame, Time)>, Error> {
        let Some(n) = self.frames.next() else {
            return Ok(None);
        };
        // The service keeps the decoder between two frames.
        let frame = self.service.session(&self.media, 0, DecodePurpose::Export).and_then(|mut s| s.frame(n));
        Ok(Some((frame.map_err(|e| fail("reading the video", e))?, self.times[n])))
    }
}

/// Finds the subject in each frame.
pub(crate) struct Finder {
    look: RefCell<Look>,
    slow: Cell<Option<Duration>>,
    turned: u32,
}

impl Finder {
    pub fn new(_: Subject, turned: u32) -> Result<Self, Error> {
        let open = FINDER.get().ok_or_else(|| fail("finding the subject", "nothing here can"))?;
        let look = open().map_err(Error::InvalidSpec)?;
        Ok(Self { look: RefCell::new(look), slow: Cell::new(None), turned })
    }

    /// How long the processor took for the last one, when it looked for it.
    pub fn slow(&self) -> Option<Duration> {
        self.slow.get()
    }

    /// `step` hears how far it is and says whether to stop.
    pub fn mask(&self, frame: &Frame, step: &dyn Fn(f64) -> bool) -> Result<Mask, Error> {
        self.closer(frame, Part::ALL, step)
    }

    /// The same for what shows in `part` of the frame, as it is stored.
    pub(super) fn closer(&self, frame: &Frame, part: Part, step: &dyn Fn(f64) -> bool) -> Result<Mask, Error> {
        let found = (self.look.borrow_mut())(&seen(frame, self.turned, part)?, step)
            .map_err(Error::InvalidSpec)?
            .ok_or(Error::Cancelled)?;
        self.slow.set(found.slow);
        Ok(Mask { data: found.mask, w: SIDE, h: SIDE }.as_stored(self.turned))
    }
}

/// The samples of one component of a picture.
#[derive(Clone, Copy)]
pub(super) struct Samples {
    start: usize,
    stride: usize,
    /// Bytes from one to the next.
    step: usize,
    wide: bool,
    pub w: usize,
    pub h: usize,
}

impl Samples {
    /// Whether each takes two bytes.
    pub fn wide(&self) -> bool {
        self.wide
    }

    /// Those of `part` of the picture.
    fn only(self, part: Part) -> Self {
        let along = |from: f64, long: f64, all: usize| {
            let first = ((from * all as f64).round() as usize).min(all - 1);
            (first, ((long * all as f64).round() as usize).clamp(1, all - first))
        };
        let ((x, w), (y, h)) = (along(part.x, part.w, self.w), along(part.y, part.h, self.h));
        Self { start: self.start + y * self.stride + x * self.step, w, h, ..self }
    }

    /// Sample `x` of row `y`.
    ///
    /// # Safety
    /// The planes these are of are still borrowed.
    pub unsafe fn code(&self, x: usize, y: usize) -> u16 {
        debug_assert!(x < self.w && y < self.h);
        let at = (self.start + y * self.stride + x * self.step) as *const u8;
        // SAFETY: inside the plane, and two bytes wide where `wide` says so.
        unsafe { if self.wide { at.cast::<u16>().read_unaligned() } else { u16::from(*at) } }
    }
}

/// The components of a frame's planes: Y′, Cb, Cr or R′, G′, B′, then alpha.
pub(super) fn components(layout: Layout, planes: &[PlaneView<'_>]) -> Result<Vec<Samples>, Error> {
    let of = |plane: &PlaneView<'_>, n: usize| Samples {
        start: plane.ptr as usize + n * plane.desc.format.bytes() / plane.desc.format.components(),
        stride: plane.stride,
        step: plane.desc.format.bytes(),
        wide: matches!(plane.desc.format, PlaneFormat::R16 | PlaneFormat::Rg16 | PlaneFormat::Rgba16),
        w: plane.desc.width,
        h: plane.desc.height,
    };
    match layout {
        Layout::Planar => Ok(planes.iter().map(|p| of(p, 0)).collect()),
        // G′, B′, R′, then alpha.
        Layout::PlanarRgb => Ok([2, 0, 1, 3].into_iter().filter_map(|i| planes.get(i)).map(|p| of(p, 0)).collect()),
        Layout::Rgba => Ok((0..4).map(|n| of(&planes[0], n)).collect()),
        other => Err(fail("the picture", format!("{other:?}"))),
    }
}

/// How `len` samples make [`SIDE`]: for each of them, the first it takes and
/// what it takes of that and the next ones. A triangle as wide as the step,
/// the way the pictures were made smaller that the model learned from.
fn taps(len: usize) -> Vec<(usize, Vec<f32>)> {
    let step = len as f64 / SIDE as f64;
    let reach = step.max(1.0);
    (0..SIDE)
        .map(|i| {
            let middle = (i as f64 + 0.5) * step;
            let (first, last) = ((middle - reach).floor().max(0.0) as usize, ((middle + reach).ceil() as usize).min(len));
            let parts: Vec<f64> =
                (first..last).map(|x| (1.0 - (x as f64 + 0.5 - middle).abs() / reach).max(0.0)).collect();
            let all: f64 = parts.iter().sum();
            (first, parts.into_iter().map(|part| (part / all) as f32).collect())
        })
        .collect()
}

/// `from` at [`SIDE`] × [`SIDE`], its codes as they are.
fn sampled(from: Samples) -> Vec<f32> {
    let (across, down) = (taps(from.w), taps(from.h));
    let mut narrow = vec![0f32; SIDE * from.h];
    par::rows(&mut narrow, SIDE, |y, row| {
        for (to, (first, parts)) in row.iter_mut().zip(&across) {
            // SAFETY: the caller holds the planes, and the taps end at the last sample.
            *to = parts.iter().enumerate().map(|(i, part)| part * f32::from(unsafe { from.code(first + i, y) })).sum();
        }
    });
    let mut out = vec![0f32; SIDE * SIDE];
    par::rows(&mut out, SIDE, |y, row| {
        let (first, parts) = &down[y];
        for (part, line) in parts.iter().zip(narrow[first * SIDE..].chunks_exact(SIDE)) {
            row.iter_mut().zip(line).for_each(|(to, v)| *to += part * v);
        }
    });
    out
}

/// `part` of `frame` as the model looks at it, upright.
fn seen(frame: &Frame, turned: u32, part: Part) -> Result<Vec<f32>, Error> {
    let format = &frame.format;
    let norm = format.norm();
    let rgb = matches!(format.layout, Layout::PlanarRgb | Layout::Rgba);
    let (kr, kb) = frame
        .color
        .and_then(|c| c.matrix.kr_kb())
        .or(MatrixCoefficients::Bt709.kr_kb())
        .map_or((0.0, 0.0), |(r, b)| (r as f32, b as f32));
    let parts = frame
        .with_planes(|planes| {
            Ok(components(format.layout, planes)?.into_iter().take(3).map(|from| sampled(from.only(part))).collect::<Vec<_>>())
        })
        .map_err(|e| fail("reading the video", e))??;
    let unit = |part: usize, i: usize| {
        let (off, div) = if rgb || part == 0 { (norm.y_off, norm.y_div) } else { (norm.c_off, norm.c_div) };
        (parts[part][i] - off as f32) / div as f32
    };
    let mut out = vec![0f32; SIDE * SIDE * 3];
    for y in 0..SIDE {
        for x in 0..SIDE {
            let (ux, uy) = upright(turned, (SIDE, SIDE), (x, y));
            let px = [0, 1, 2].map(|part| unit(part, y * SIDE + x));
            let [r, g, b] = if rgb {
                px
            } else {
                let (r, b) = (px[0] + 2.0 * (1.0 - kr) * px[2], px[0] + 2.0 * (1.0 - kb) * px[1]);
                [r, (px[0] - kr * r - kb * b) / (1.0 - kr - kb), b]
            };
            for (part, v) in [r, g, b].into_iter().enumerate() {
                out[(part * SIDE + uy) * SIDE + ux] = v.clamp(0.0, 1.0);
            }
        }
    }
    Ok(out)
}
