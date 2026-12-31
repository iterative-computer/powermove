//! Media opened by another process. A renderer that draws what strangers send
//! doesn't read their files itself (`docs/engine/walls.md`): it sets an
//! [`Opener`], and from then on every file is opened, demuxed and decoded by
//! that, and this process gets facts and samples. Without one (every Mac)
//! nothing here does anything.

use std::path::Path;
use std::sync::OnceLock;

use crate::audio::AudioStreamInfo;
use crate::clip::ClipTiming;
use crate::decode::{Backend, DecodePurpose, DecoderInfo};
use crate::error::{MediaError, Result};
use crate::frame::DecodedFrame;
use crate::image::{Animation, Rendition, StillImage};
use crate::index::FrameIndex;
use crate::pool::FramePool;
use crate::probe::{MediaProbe, Probed};

/// Whoever opens this process's files.
pub trait Opener: Send + Sync {
    /// What [`MediaSource::open`](crate::decode::service::MediaSource::open)
    /// learns of a movie.
    fn movie(&self, path: &Path) -> Result<Movie>;
    fn probe(&self, path: &Path) -> Result<Probed>;
    /// The movie's frames, decoded as [`decode::open`](crate::decode::open)
    /// would have it.
    fn frames(
        &self,
        path: &Path,
        purpose: DecodePurpose,
        prefer: Option<Backend>,
        pool: &FramePool,
    ) -> Result<Box<dyn Frames>>;
    fn still(&self, path: &Path, pool: &FramePool, rendition: Rendition) -> Result<StillImage>;
    /// A picture inside another file: a model's texture.
    fn still_of(&self, bytes: &[u8], pool: &FramePool) -> Result<StillImage>;
    fn animation(&self, path: &Path) -> Result<Option<Animation>>;
    fn has_gain_map(&self, path: &Path) -> Result<bool>;
    /// The sound `pm-audio` plays of the file.
    fn sound(&self, path: &Path, stream: Option<usize>, timing: ClipTiming) -> Result<Sound>;
}

pub struct Movie {
    pub probe: MediaProbe,
    pub index: FrameIndex,
    pub extradata: Vec<u8>,
}

/// One movie's frames, in any order.
pub trait Frames: Send {
    fn info(&self) -> DecoderInfo;
    /// The decoded picture of sample `sample` of the index.
    fn frame(&mut self, sample: usize) -> Result<DecodedFrame>;
}

pub struct Sound {
    pub info: AudioStreamInfo,
    /// Clip sample of program sample 0 ([`crate::audio::clip_lead`]).
    pub lead: i64,
    pub samples: Box<dyn Samples>,
}

/// One stream's program samples, as [`crate::audio::AudioDecoder`] reads them.
pub trait Samples: Send {
    fn seek_anchored(&mut self, index: u64) -> Result<()>;
    /// Adds up to `frames` samples to each channel of `out`, and says how
    /// many.
    fn read(&mut self, out: &mut [Vec<f32>], frames: usize) -> Result<usize>;
}

static OPENER: OnceLock<Box<dyn Opener>> = OnceLock::new();

/// From here on `opener` opens every file of this process. Once only.
pub fn set(opener: Box<dyn Opener>) {
    assert!(OPENER.set(opener).is_ok(), "an opener was set before");
}

pub fn opener() -> Option<&'static dyn Opener> {
    OPENER.get().map(Box::as_ref)
}

/// Called first by whatever hands a file to a decoder: refused where another
/// process opens them, so that nothing falls back to opening one here.
pub fn here() -> Result<()> {
    match opener() {
        Some(_) => Err(MediaError::unsupported("files are opened by another process")),
        None => Ok(()),
    }
}
