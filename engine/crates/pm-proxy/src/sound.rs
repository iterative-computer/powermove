//! The small copy of a file that is only sound: AAC with the original's rate
//! and channels that starts and ends on the same samples.
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use pm_media::audio::{AudioDecoder, AudioStreamInfo, default_speakers};
use pm_protocol::priority::{ProxyFormat, ProxySize};
use tempfile::NamedTempFile;

use crate::generate::{room_for, run_encoder, verify_source_hash};
use crate::{GeneratedProxy, GenerationRequest, ProxyError, ProxyRecipe, Result, free_bytes};

/// The rates AAC knows; the encoder would resample any other.
const RATES: [u32; 12] =
    [96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000];
/// How many channels it keeps as they are: mono, stereo, 5.1 and 7.1.
const CHANNELS: [usize; 4] = [1, 2, 6, 8];
/// What a channel gets a second, in bits: nobody hears it while editing.
const RATE: u64 = 128_000;
/// Silence the encoder gets first, which the copy's reader skips with its
/// priming: AAC blurs a sound that begins on its very first sample.
const LEAD: usize = 2048;
/// Samples read at once.
const BLOCK: usize = 1 << 14;

fn unreadable(error: pm_media::error::MediaError) -> ProxyError {
    ProxyError::InvalidMedia(format!("source sound: {error}"))
}

/// The bytes a small copy of `sound` takes.
fn small_bytes(sound: &AudioStreamInfo) -> Option<u64> {
    Some((sound.duration()? * (RATE * sound.channels() as u64) as f64 / 8.) as u64)
}

/// Makes the small copy of `request.source`, of which `format` and `size` say
/// nothing. `None` for a file that is as small as its copy would be, or whose
/// sound AAC can't hold with its own rate and channels.
pub fn generate_sound(request: GenerationRequest<'_>) -> Result<Option<GeneratedProxy>> {
    let decoder = AudioDecoder::open(request.source, None).map_err(unreadable)?;
    let sound = decoder.info().clone();
    let Some(bytes) = small_bytes(&sound) else {
        return Ok(None);
    };
    let channels = sound.channels();
    // A copy has one stream, and a project may play any of a file's.
    if !RATES.contains(&sound.sample_rate)
        || !CHANNELS.contains(&channels)
        || sound.speakers != default_speakers(channels)
        || !sound.alone
        || request.source.metadata()?.len() <= bytes
    {
        return Ok(None);
    }
    let recipe = ProxyRecipe {
        version: ProxyRecipe::VERSION,
        requested_format: ProxyFormat::Small,
        requested_size: ProxySize::Small,
        width: 0,
        height: 0,
        source_depth: 0,
        source_has_alpha: false,
        sequence: None,
        intra: None,
    };
    verify_source_hash(request.source, request.source_hash, &request.control)?;
    match request.store.lookup(request.source_hash, &recipe) {
        Ok(Some(stored)) => return Ok(Some(GeneratedProxy { stored, reused: true })),
        Err(ProxyError::CorruptStore(_)) => request.store.remove(request.source_hash, &recipe)?,
        Ok(None) => (),
        Err(e) => return Err(e),
    }
    room_for(&request, &free_bytes, bytes)?;
    let temp = NamedTempFile::new_in(request.store.root())?;
    let samples = encode(&request, decoder, bytes, temp.path())?;
    verify_source_hash(request.source, request.source_hash, &request.control)?;
    validate(temp.path(), &sound, samples)?;
    let stored = request.store.commit(request.source_hash, &recipe, temp)?;
    Ok(Some(GeneratedProxy { stored, reused: false }))
}

/// Encodes what the engine plays of the original, so the copy has the same
/// first sample whatever the original's container says of it. Returns how many
/// there are.
fn encode(
    request: &GenerationRequest<'_>,
    decoder: AudioDecoder,
    bytes: u64,
    destination: &Path,
) -> Result<u64> {
    let sound = decoder.info();
    let (rate, layout) = (sound.sample_rate.to_string(), format!("{}c", sound.channels()));
    let progress = NamedTempFile::new_in(request.store.root())?;
    let mut cmd = Command::new(request.ffmpeg);
    cmd.args(["-hide_banner", "-loglevel", "error", "-y"]);
    cmd.args(["-f", "f32le", "-ar", &rate, "-ch_layout", &layout, "-i", "pipe:0"]);
    cmd.args(["-c:a", "aac", "-b:a", &(RATE * sound.channels() as u64).to_string()]);
    // The program begins after the lead, to the sample.
    cmd.args(["-bsf:a", &format!("setts=pts=PTS-{LEAD}:dts=DTS-{LEAD}")]);
    cmd.args(["-avoid_negative_ts", "disabled", "-movie_timescale", &rate, "-f", "mov"]);
    cmd.arg("-progress").arg(progress.path()).args(["-stats_period", "0.25"]);
    cmd.arg(destination).stdin(Stdio::piped());
    let total = sound.duration().map(|seconds| (progress.path(), seconds * 1e6));
    let samples = AtomicU64::new(0);
    let feed = |to: ChildStdin| {
        samples.store(send(decoder, to)?, Ordering::Relaxed);
        Ok(())
    };
    run_encoder(request, cmd, destination, bytes, &free_bytes, total, Some(Box::new(feed)))?;
    Ok(samples.into_inner())
}
fn send(mut decoder: AudioDecoder, to: ChildStdin) -> Result<u64> {
    let channels = decoder.info().channels();
    let mut to = BufWriter::new(to);
    to.write_all(&vec![0; LEAD * channels * 4])?;
    let mut block = vec![Vec::with_capacity(BLOCK); channels];
    let mut samples = 0;
    loop {
        block.iter_mut().for_each(Vec::clear);
        let read = decoder.read(&mut block, BLOCK).map_err(unreadable)?;
        if read == 0 {
            break;
        }
        for n in 0..read {
            for channel in &block {
                to.write_all(&channel[n].to_le_bytes())?;
            }
        }
        samples += read as u64;
    }
    to.flush()?;
    Ok(samples)
}

/// As the engine reads it, which is what plays it.
fn validate(copy: &Path, sound: &AudioStreamInfo, samples: u64) -> Result<()> {
    let wrong = |what: &str| ProxyError::Validation(format!("the small copy's {what}"));
    let mut decoder = AudioDecoder::open(copy, None).map_err(|e| wrong(&format!("sound: {e}")))?;
    let made = decoder.info();
    if made.sample_rate != sound.sample_rate || made.speakers != sound.speakers {
        return Err(wrong("sound isn't its original's"));
    }
    let mut block = vec![Vec::with_capacity(BLOCK); made.channels()];
    let mut length = 0;
    loop {
        block.iter_mut().for_each(Vec::clear);
        match decoder.read(&mut block, BLOCK).map_err(|e| wrong(&format!("sound: {e}")))? {
            0 => break,
            read => length += read as u64,
        }
    }
    if length != samples {
        return Err(wrong(&format!("length is {length} samples for {samples}")));
    }
    Ok(())
}
