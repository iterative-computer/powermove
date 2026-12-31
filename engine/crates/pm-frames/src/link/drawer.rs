//! The side that draws: it asks for what it would otherwise open.

use std::io::{Error, ErrorKind, Read, Result, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use pm_glsl::{Failure, FailureStage};
use pm_media::MediaError;
use pm_media::audio::AudioStreamInfo;
use pm_media::clip::ClipTiming;
use pm_media::decode::{Backend, DecodePurpose, DecoderInfo};
use pm_media::elsewhere::{self, Frames, Movie, Samples, Sound};
use pm_media::frame::{DecodedFrame, PixelFormat, Pixels, PoolFrame, PoolPlane};
use pm_media::image::{Animation, ImageColor, Rendition, StillImage};
use pm_media::pool::{FramePool, ROW_ALIGN};
use pm_media::probe::Probed;
use serde::de::DeserializeOwned;

use super::{Ask, Film, No, Picture, Rows, all_of, hear, planes, say};
use crate::contract::{FILES, Hash};

/// From here on this process opens no media and compiles no shader: whoever
/// is at the other end of `links` does ([`super::serve`]). `folder` holds the
/// files both of them know. Once only.
pub fn open_elsewhere(folder: &Path, links: Vec<UnixStream>) -> Result<()> {
    // For as long as the process is there.
    let drawer: &Drawer = Box::leak(Box::new(Drawer {
        files: folder.join(FILES).canonicalize()?,
        links: Mutex::new((links.len(), links)),
        free: Condvar::new(),
        number: AtomicU64::new(0),
    }));
    pm_glsl::compiler::set_elsewhere(Box::new(move |request, time| {
        let answer = drawer.over(|link| {
            say(link, &Ask::Shader(Box::new(request), time))?;
            hear::<std::result::Result<_, Failure>>(link)
        });
        answer.unwrap_or_else(|e| Err(Failure::new(FailureStage::CompilerProcess, e.to_string())))
    }));
    elsewhere::set(Box::new(drawer));
    Ok(())
}

struct Drawer {
    files: PathBuf,
    /// How many still work, and those nobody uses.
    links: Mutex<(usize, Vec<UnixStream>)>,
    free: Condvar,
    number: AtomicU64,
}

impl Drawer {
    /// Has `talk` use a connection of its own. One that breaks, or on which
    /// something was said that can't be, isn't used again.
    fn over<T>(&self, talk: impl FnOnce(&mut UnixStream) -> Result<T>) -> Result<T> {
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        let mut link = loop {
            match links.1.pop() {
                Some(link) => break link,
                None if links.0 == 0 => return Err(ErrorKind::NotConnected.into()),
                None => links = self.free.wait(links).unwrap_or_else(PoisonError::into_inner),
            }
        };
        drop(links);
        let done = talk(&mut link);
        let mut links = self.links.lock().unwrap_or_else(PoisonError::into_inner);
        match done {
            Ok(_) => links.1.push(link),
            Err(_) => links.0 -= 1,
        }
        self.free.notify_all();
        done
    }

    /// The answer to `ask`, and what `more` reads after it.
    fn ask_for<T: DeserializeOwned, M>(
        &self,
        ask: &Ask,
        more: impl FnOnce(&T, &mut UnixStream) -> Result<M>,
    ) -> pm_media::Result<(T, M)> {
        self.ask_with(ask, &[], more)
    }

    /// The same, for a question that ends with `bytes`.
    fn ask_with<T: DeserializeOwned, M>(
        &self,
        ask: &Ask,
        bytes: &[u8],
        more: impl FnOnce(&T, &mut UnixStream) -> Result<M>,
    ) -> pm_media::Result<(T, M)> {
        let answer = self.over(|link| {
            say(link, ask)?;
            link.write_all(bytes)?;
            Ok(match hear::<std::result::Result<T, No>>(link)? {
                Ok(fact) => {
                    let more = more(&fact, link)?;
                    Ok((fact, more))
                }
                Err(no) => Err(no),
            })
        })?;
        answer.map_err(MediaError::from)
    }

    fn ask<T: DeserializeOwned>(&self, ask: &Ask) -> pm_media::Result<T> {
        self.ask_for(ask, |_, _| Ok(())).map(|(fact, ())| fact)
    }

    /// The picture `ask` is about, whose question ends with `bytes`.
    fn picture(&self, ask: &Ask, bytes: &[u8], pool: &FramePool) -> pm_media::Result<StillImage> {
        let (picture, frame) =
            self.ask_with(ask, bytes, |picture: &Picture, link| frame(link, &picture.samples, pool))?;
        if !(1..=8).contains(&picture.orientation) {
            return Err(MediaError::invalid("a picture turned in no way there is"));
        }
        Ok(StillImage {
            frame,
            format: picture.format,
            backend: picture.backend,
            bit_depth: picture.bit_depth,
            float: picture.float,
            color: ImageColor { icc: picture.icc, ..picture.color },
            orientation: picture.orientation,
            oriented: picture.oriented,
        })
    }

    fn number(&self) -> u64 {
        self.number.fetch_add(1, Ordering::Relaxed)
    }

    /// Which file of the folder `path` is. A sequence's numbered names lead
    /// there as well.
    fn file(&self, path: &Path) -> pm_media::Result<Hash> {
        let real = path.canonicalize()?;
        let name = real.strip_prefix(&self.files).ok().and_then(Path::to_str);
        let hash = name.and_then(|name| Hash::try_from(name.to_owned()).ok());
        hash.ok_or_else(|| MediaError::unsupported("not a file of this folder"))
    }

    fn film(&self, ask: &Ask, path: &Path) -> pm_media::Result<Film> {
        let mut film: Film = self.ask(ask)?;
        film.probe.path = path.to_owned();
        Ok(film)
    }
}

impl elsewhere::Opener for &'static Drawer {
    fn movie(&self, path: &Path) -> pm_media::Result<Movie> {
        let Film { mut probe, rest, index, extradata } = self.film(&Ask::Movie(self.file(path)?), path)?;
        rest.give(&mut probe);
        let index = index.ok_or_else(|| MediaError::invalid("no video index"))?;
        if index.frames.iter().any(|frame| frame.sample >= index.samples.len()) {
            return Err(MediaError::invalid("a frame without a sample"));
        }
        Ok(Movie { probe, index, extradata })
    }

    fn probe(&self, path: &Path) -> pm_media::Result<Probed> {
        let Film { mut probe, rest, index, .. } = self.film(&Ask::Probe(self.file(path)?), path)?;
        rest.give(&mut probe);
        Ok(Probed { probe, index })
    }

    fn frames(
        &self,
        path: &Path,
        purpose: DecodePurpose,
        prefer: Option<Backend>,
        pool: &FramePool,
    ) -> pm_media::Result<Box<dyn Frames>> {
        let number = self.number();
        let ask = Ask::Frames { file: self.file(path)?, purpose, prefer, as_number: number };
        let info = self.ask(&ask)?;
        let open = Open { drawer: self, number };
        Ok(Box::new(OpenFrames { open, info, pool: pool.clone() }))
    }

    fn still(&self, path: &Path, pool: &FramePool, rendition: Rendition) -> pm_media::Result<StillImage> {
        self.picture(&Ask::Still(self.file(path)?, rendition), &[], pool)
    }

    fn still_of(&self, bytes: &[u8], pool: &FramePool) -> pm_media::Result<StillImage> {
        self.picture(&Ask::StillOf(bytes.len()), bytes, pool)
    }

    fn animation(&self, path: &Path) -> pm_media::Result<Option<Animation>> {
        self.ask(&Ask::Animation(self.file(path)?))
    }

    fn has_gain_map(&self, path: &Path) -> pm_media::Result<bool> {
        self.ask(&Ask::GainMap(self.file(path)?))
    }

    fn sound(&self, path: &Path, stream: Option<usize>, timing: ClipTiming) -> pm_media::Result<Sound> {
        let number = self.number();
        let ask = Ask::Sound { file: self.file(path)?, stream, timing, as_number: number };
        let (mut info, lead): (AudioStreamInfo, i64) = self.ask(&ask)?;
        info.path = path.to_owned();
        let samples = OpenSound { open: Open { drawer: self, number } };
        Ok(Sound { info, lead, samples: Box::new(samples) })
    }
}

/// Something open on the other side, for as long as this is.
struct Open {
    drawer: &'static Drawer,
    number: u64,
}

impl Drop for Open {
    fn drop(&mut self) {
        let _ = self.drawer.over(|link| {
            say(link, &Ask::Close(self.number))?;
            hear::<()>(link)
        });
    }
}

struct OpenFrames {
    open: Open,
    info: DecoderInfo,
    pool: FramePool,
}

impl Frames for OpenFrames {
    fn info(&self) -> DecoderInfo {
        self.info.clone()
    }

    fn frame(&mut self, sample: usize) -> pm_media::Result<DecodedFrame> {
        let ask = Ask::Frame { of: self.open.number, sample };
        let read = |format: &PixelFormat, link: &mut UnixStream| frame(link, format, &self.pool);
        self.open.drawer.ask_for(&ask, read).map(|(_, frame)| frame)
    }
}

struct OpenSound {
    open: Open,
}

impl Samples for OpenSound {
    fn seek_anchored(&mut self, to: u64) -> pm_media::Result<()> {
        self.open.drawer.ask(&Ask::Seek { of: self.open.number, to })
    }

    fn read(&mut self, out: &mut [Vec<f32>], frames: usize) -> pm_media::Result<usize> {
        let ask = Ask::Read { of: self.open.number, frames };
        let channels = out.len();
        let (_, bytes) = self.open.drawer.ask_for(&ask, |n: &usize, link| {
            if *n > frames {
                return Err(ErrorKind::InvalidData.into());
            }
            let mut bytes = vec![0; n * channels * 4];
            link.read_exact(&mut bytes)?;
            Ok(bytes)
        })?;
        let n = bytes.len() / 4 / channels.max(1);
        for (channel, bytes) in out.iter_mut().zip(bytes.chunks_exact((n * 4).max(1))) {
            channel.extend(bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        }
        Ok(n)
    }
}

/// Reads a picture's samples into memory of `pool`.
fn frame(link: &UnixStream, format: &PixelFormat, pool: &FramePool) -> Result<DecodedFrame> {
    let planes = planes(format).ok_or(ErrorKind::InvalidData)?;
    let row = |plane: &pm_media::frame::PlaneDesc| plane.width * plane.format.bytes();
    let stride = |plane| row(plane).next_multiple_of(ROW_ALIGN);
    let all = planes.iter().map(|plane| stride(plane) * plane.height).sum();
    let slot = pool.acquire(all).map_err(Error::other)?;
    let (mut offset, mut there) = (0, vec![]);
    for plane in &planes {
        let stride = stride(plane);
        // SAFETY: inside the slot, which has room for all planes.
        let at = unsafe { slot.ptr().add(offset) };
        let rows = Rows { at, stride, row: row(plane), rows: plane.height };
        // SAFETY: rows of a slot nobody else has yet.
        unsafe { all_of(link, &rows, libc::readv) }?;
        there.push(PoolPlane { slot: slot.clone(), offset, stride, decoder_ptr: at as usize });
        offset += stride * plane.height;
    }
    Ok(DecodedFrame {
        pts: 0,
        format: Arc::new(PixelFormat { planes, ..format.clone() }),
        pixels: Pixels::Pool(Arc::new(PoolFrame { planes: there, owner: None, copied: true })),
        color: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_media::elsewhere::Opener;
    use pm_protocol::color::{AlphaMode, Transfer};
    use serde_json::{Value, json};

    /// A drawer whose one connection answers `said`, whatever it is asked.
    fn told(name: &str, said: Vec<u8>) -> (&'static Drawer, PathBuf) {
        let files = std::env::temp_dir().join(format!("pm-link-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&files).unwrap();
        let file = files.join(Hash::of(b"").as_str());
        std::fs::write(&file, "").unwrap();
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        std::thread::spawn(move || {
            let _ = hear::<Value>(&mut theirs).and_then(|_| theirs.write_all(&said));
        });
        let drawer = Drawer {
            files: files.canonicalize().unwrap(),
            links: Mutex::new((1, vec![ours])),
            free: Condvar::new(),
            number: AtomicU64::new(0),
        };
        (Box::leak(Box::new(drawer)), file)
    }

    fn spoken(fact: &Value) -> Vec<u8> {
        let text = fact.to_string();
        let mut all = (text.len() as u32).to_le_bytes().to_vec();
        all.extend(text.as_bytes());
        all
    }

    fn picture(change: impl FnOnce(&mut Value)) -> Vec<u8> {
        let mut still = json!({
            "samples": {
                "layout": "Rgba", "bits": 8, "alignment": "lsb", "range": "full",
                "log2_chroma_w": 0, "log2_chroma_h": 0, "alpha_bits": 8,
                "planes": [{ "format": "Rgba8", "width": 2, "height": 2 }],
                "width": 2, "height": 2, "label": "", "rgba_premultiplied": false
            },
            "format": "png", "backend": "imageCrate", "bit_depth": 8, "float": false,
            "color": ImageColor::plain(Transfer::DisplayE, AlphaMode::Straight), "icc": null, "orientation": 1, "oriented": true
        });
        change(&mut still);
        let mut all = spoken(&json!({ "Ok": still }));
        all.extend([9; 16]);
        all
    }

    /// An opener that was taken over may say anything. It is a picture of the
    /// size it says, or an error, and after one of those nobody listens.
    #[test]
    fn a_lie_is_an_error() {
        let read = |name: &str, said: Vec<u8>| {
            let (drawer, file) = told(name, said);
            let read = drawer.still(&file, &FramePool::new(0), Rendition::Hdr);
            let left = drawer.links.lock().unwrap().0;
            std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
            (read, left)
        };
        let (still, left) = read("true", picture(|_| ()));
        assert_eq!((still.unwrap().frame.bytes() > 0, left), (true, 1));
        let lies: [(&str, fn(&mut Value)); 9] = [
            ("wide", |s| s["samples"]["width"] = json!(1000)),
            ("plane", |s| s["samples"]["planes"][0]["height"] = json!(1 << 30)),
            ("none", |s| s["samples"]["planes"] = json!([])),
            ("two", |s| {
                let plane = s["samples"]["planes"][0].clone();
                s["samples"]["planes"] = json!([plane, plane]);
            }),
            ("zero", |s| {
                s["samples"]["width"] = json!(0);
                s["samples"]["planes"][0]["width"] = json!(0);
            }),
            ("huge", |s| {
                for side in ["width", "height"] {
                    s["samples"][side] = json!(65_536);
                    s["samples"]["planes"][0][side] = json!(65_536);
                }
            }),
            ("other", |s| s["samples"]["layout"] = json!("Planar")),
            ("shift", |s| s["samples"]["log2_chroma_w"] = json!(200)),
            ("bits", |s| s["samples"]["bits"] = json!(200)),
        ];
        for (name, lie) in lies {
            let (still, left) = read(name, picture(lie));
            assert!(still.is_err(), "{name}");
            assert_eq!(left, 0, "{name}");
        }
        let mut short = picture(|_| ());
        short.truncate(short.len() - 1);
        for (name, said) in [
            ("short", short),
            ("nothing", vec![]),
            ("endless", u32::MAX.to_le_bytes().to_vec()),
            ("noise", spoken(&json!("noise"))),
        ] {
            let (still, left) = read(name, said);
            assert!(still.is_err(), "{name}");
            assert_eq!(left, 0, "{name}");
        }
        let (still, left) = read("no", spoken(&json!({ "Err": {
            "kind": "Invalid", "code": 0, "what": "", "message": "a reason"
        } })));
        assert_eq!((still.unwrap_err().to_string().as_str(), left), ("invalid media: a reason", 1));
    }
}
