//! The way between the two boxes of a machine that renders in the cloud
//! (`docs/engine/walls.md`). One process has the files and no card
//! ([`serve`]), the other draws and has the pixels ([`open_elsewhere`]).
//!
//! They have some connections between them, made before either starts. On each
//! goes one question at a time: a length, that much JSON, and after an answer
//! the samples it names, packed. How many bytes of samples follow is never
//! said: both know it from the answer, and one that lies about it has nobody
//! left who understands it.

mod drawer;
mod opener;

pub use drawer::open_elsewhere;
pub use opener::serve;

use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::net::UnixStream;

use pm_glsl::compiler::Request;
use pm_media::MediaError;
use pm_media::clip::ClipTiming;
use pm_media::decode::{Backend, DecodePurpose};
use pm_media::frame::{Layout, PixelFormat, PlaneDesc, PlaneFormat};
use pm_media::image::{ImageBackend, ImageColor, ImageFormat, Rendition};
use pm_media::index::FrameIndex;
use pm_media::pool::ceil_rshift;
use pm_media::probe::MediaProbe;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::contract::Hash;

/// The first handle of the connections: the ones before are a process's own.
pub const FIRST: RawFd = 3;
/// The most JSON either says at once: the index of a day of film.
const MOST: usize = 512 << 20;
/// The most samples of one picture, and its longest side.
const PICTURE: usize = 2 << 30;
/// The most a picture inside another file takes there.
const INSIDE: usize = 512 << 20;
const SIDE: usize = 65_536;

/// What the drawer asks for. Files have no other names than their hashes.
#[derive(Serialize, Deserialize)]
enum Ask {
    Movie(Hash),
    Probe(Hash),
    Still(Hash, Rendition),
    /// A picture that is in no file of its own: so many bytes follow.
    StillOf(usize),
    Animation(Hash),
    GainMap(Hash),
    /// Opens a movie's frames, by a number of the drawer's.
    Frames {
        file: Hash,
        purpose: DecodePurpose,
        prefer: Option<Backend>,
        as_number: u64,
    },
    Frame {
        of: u64,
        sample: usize,
    },
    /// Opens a file's sound, the same way.
    Sound {
        file: Hash,
        stream: Option<usize>,
        timing: ClipTiming,
        as_number: u64,
    },
    Seek {
        of: u64,
        to: u64,
    },
    Read {
        of: u64,
        frames: usize,
    },
    Close(u64),
    Shader(Box<Request>, std::time::Duration),
}

/// What a movie is. Its probe as every caller gets it leaves some of itself
/// out, which goes beside it.
#[derive(Serialize, Deserialize)]
struct Film {
    probe: MediaProbe,
    rest: Rest,
    index: Option<FrameIndex>,
    extradata: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct Rest {
    /// The codec's numbers, where the file has a picture.
    codec: Option<[i64; 7]>,
    /// Which of its sounds can be read.
    sounds: Vec<bool>,
    icc: Option<Vec<u8>>,
}

impl Rest {
    fn of(probe: &MediaProbe) -> Rest {
        let video = probe.video.as_ref();
        let sounds = probe.streams.iter().filter_map(|s| s.audio.as_ref());
        Rest {
            codec: video.map(|v| {
                let c = &v.codec;
                [
                    c.codec_id as i64,
                    c.color_primaries as i64,
                    c.color_trc as i64,
                    c.color_space as i64,
                    c.color_range as i64,
                    c.chroma_location as i64,
                    c.field_order as i64,
                ]
            }),
            sounds: sounds.map(|a| a.decodable).collect(),
            icc: video.and_then(|v| v.color.icc.as_ref()).map(|icc| icc.data.clone()),
        }
    }

    fn give(self, probe: &mut MediaProbe) {
        if let (Some(video), Some(numbers)) = (&mut probe.video, self.codec) {
            let c = &mut video.codec;
            c.codec_id = numbers[0] as _;
            c.color_primaries = numbers[1] as _;
            c.color_trc = numbers[2] as _;
            c.color_space = numbers[3] as _;
            c.color_range = numbers[4] as _;
            c.chroma_location = numbers[5] as _;
            c.field_order = numbers[6] as _;
            if let (Some(icc), Some(data)) = (&mut video.color.icc, self.icc) {
                icc.data = data;
            }
        }
        let sounds = probe.streams.iter_mut().filter_map(|s| s.audio.as_mut());
        for (sound, readable) in sounds.zip(self.sounds) {
            sound.decodable = readable;
        }
    }
}

/// A still, but its samples.
#[derive(Serialize, Deserialize)]
struct Picture {
    samples: PixelFormat,
    format: ImageFormat,
    backend: ImageBackend,
    bit_depth: u8,
    float: bool,
    color: ImageColor,
    icc: Option<Vec<u8>>,
    orientation: u8,
    oriented: bool,
}

/// Why there is no answer: a [`MediaError`] that comes out as it went in.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct No {
    kind: Kind,
    code: i32,
    what: String,
    message: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
enum Kind {
    Missing,
    NoPermission,
    Io,
    Invalid,
    Unsupported,
    Ffmpeg,
    Dav1d,
    OpenExr,
    Image,
    OutOfMemory,
    Decode,
    Cancelled,
}

impl From<MediaError> for No {
    fn from(e: MediaError) -> No {
        use MediaError as E;
        let (kind, code, what, message) = match e {
            E::Io(e) => {
                let kind = match e.kind() {
                    ErrorKind::NotFound => Kind::Missing,
                    ErrorKind::PermissionDenied => Kind::NoPermission,
                    ErrorKind::InvalidData | ErrorKind::UnexpectedEof => Kind::Invalid,
                    _ => Kind::Io,
                };
                (kind, e.raw_os_error().unwrap_or(0), String::new(), e.to_string())
            }
            E::Invalid(m) => (Kind::Invalid, 0, String::new(), m),
            E::Unsupported(m) => (Kind::Unsupported, 0, String::new(), m),
            E::Ffmpeg { what, code, message } => (Kind::Ffmpeg, code, what, message),
            E::Dav1d { what, code } => (Kind::Dav1d, code, what, String::new()),
            E::OpenExr { what, code, message } => (Kind::OpenExr, code, what, message),
            E::Image(m) => (Kind::Image, 0, String::new(), m),
            e @ E::OutOfMemory(_) => (Kind::OutOfMemory, 0, String::new(), e.to_string()),
            E::Cancelled => (Kind::Cancelled, 0, String::new(), String::new()),
            E::Decode(m) => (Kind::Decode, 0, String::new(), m),
            other => (Kind::Decode, 0, String::new(), other.to_string()),
        };
        No { kind, code, what, message }
    }
}

impl From<No> for MediaError {
    fn from(no: No) -> MediaError {
        use MediaError as E;
        let No { kind, code, what, message } = no;
        match kind {
            Kind::Missing => E::Io(Error::new(ErrorKind::NotFound, message)),
            Kind::NoPermission => E::Io(Error::new(ErrorKind::PermissionDenied, message)),
            Kind::Io if code != 0 => E::Io(Error::from_raw_os_error(code)),
            Kind::Io => E::Io(Error::other(message)),
            Kind::Invalid => E::Invalid(message),
            Kind::Unsupported => E::Unsupported(message),
            Kind::Ffmpeg => E::Ffmpeg { what, code, message },
            Kind::Dav1d => E::Dav1d { what, code },
            Kind::OpenExr => E::OpenExr { what, code, message },
            Kind::Image => E::Image(message),
            Kind::OutOfMemory => E::OutOfMemory(0),
            Kind::Decode => E::Decode(message),
            Kind::Cancelled => E::Cancelled,
        }
    }
}

/// The connections this process was started with. Whatever it starts itself
/// doesn't get them.
pub fn handed(how_many: usize) -> Result<Vec<UnixStream>> {
    let one = |n: usize| {
        let fd = FIRST + n as RawFd;
        // SAFETY: a number and flags.
        if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
            return Err(Error::last_os_error());
        }
        // SAFETY: it is open, and nobody else here knows of it.
        Ok(unsafe { UnixStream::from_raw_fd(fd) })
    };
    (0..how_many).map(one).collect()
}

fn say(link: &mut UnixStream, what: &impl Serialize) -> Result<()> {
    let mut bytes = vec![0; 4];
    serde_json::to_writer(&mut bytes, what)?;
    let length = u32::try_from(bytes.len() - 4).map_err(Error::other)?;
    bytes[..4].copy_from_slice(&length.to_le_bytes());
    link.write_all(&bytes)
}

fn hear<T: DeserializeOwned>(link: &mut UnixStream) -> Result<T> {
    let mut length = [0; 4];
    link.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length > MOST {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut bytes = Vec::new();
    link.take(length as u64).read_to_end(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// The planes a picture of this kind and size has, if there is one. Nothing
/// else about them is believed.
fn planes(f: &PixelFormat) -> Option<Vec<PlaneDesc>> {
    use PlaneFormat::*;
    let (w, h) = (f.width, f.height);
    let sides = (1..=SIDE).contains(&w) && (1..=SIDE).contains(&h);
    let chroma = f.log2_chroma_w <= 2 && f.log2_chroma_h <= 2;
    if !sides || !chroma || !(1..=16).contains(&f.bits) || f.alpha_bits > 16 {
        return None;
    }
    let deep = |bits: u8, one, two| if bits > 8 { two } else { one };
    let plane = |format, width, height| PlaneDesc { format, width, height };
    let (cw, ch) = (ceil_rshift(w, f.log2_chroma_w), ceil_rshift(h, f.log2_chroma_h));
    let luma = plane(deep(f.bits, R8, R16), w, h);
    let mut all = match f.layout {
        Layout::Biplanar | Layout::BiplanarAlpha => {
            vec![luma, plane(deep(f.bits, Rg8, Rg16), cw, ch)]
        }
        Layout::Planar | Layout::PlanarRgb => {
            let other = plane(luma.format, cw, ch);
            vec![luma, other.clone(), other]
        }
        Layout::Ayuv16 => vec![plane(Rgba16, w, h)],
        Layout::Cbycry16 => vec![plane(Rgba16, w.div_ceil(2), h)],
        Layout::Rgba => {
            let packed = f.planes.first().map(|p| p.format)?;
            let four = matches!(packed, Rgba8 | Rgba16 | Rgba16Float | Rgba32Float);
            four.then(|| vec![plane(packed, w, h)])?
        }
    };
    let apart = matches!(f.layout, Layout::BiplanarAlpha | Layout::Planar | Layout::PlanarRgb);
    if apart && f.alpha_bits > 0 {
        all.push(plane(deep(f.alpha_bits, R8, R16), w, h));
    }
    let bytes: usize = all.iter().map(|p| p.width * p.height * p.format.bytes()).sum();
    (f.planes == all && bytes <= PICTURE).then_some(all)
}

/// Rows of samples in memory, some of it between them.
struct Rows {
    at: *mut u8,
    stride: usize,
    row: usize,
    rows: usize,
}

/// Has all of the rows go through `step` (`readv` or `writev`), which takes as
/// much as it can.
///
/// # Safety
/// The memory is there, and nobody else's for as long as this takes.
unsafe fn all_of(
    link: &UnixStream,
    rows: &Rows,
    step: unsafe extern "C" fn(RawFd, *const libc::iovec, libc::c_int) -> isize,
) -> Result<()> {
    let (row, count) = if rows.stride == rows.row {
        (rows.row * rows.rows, 1)
    } else {
        (rows.row, rows.rows)
    };
    let mut done = 0;
    while done < row * count {
        let (first, into) = (done / row, done % row);
        let pieces: Vec<libc::iovec> = (first..count.min(first + 256))
            .map(|y| {
                let skip = if y == first { into } else { 0 };
                // SAFETY: inside the rows.
                let at = unsafe { rows.at.add(y * rows.stride + skip) };
                libc::iovec { iov_base: at.cast(), iov_len: row - skip }
            })
            .collect();
        // SAFETY: pieces of the rows, as the caller promises.
        match unsafe { step(link.as_raw_fd(), pieces.as_ptr(), pieces.len() as libc::c_int) } {
            n @ 1.. => done += n as usize,
            0 => return Err(ErrorKind::UnexpectedEof.into()),
            _ => match Error::last_os_error() {
                e if e.kind() == ErrorKind::Interrupted => {}
                e => return Err(e),
            },
        }
    }
    Ok(())
}
