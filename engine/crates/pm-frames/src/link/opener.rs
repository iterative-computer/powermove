//! The side that has the files: every C library that reads one runs here.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Result, Write};
use std::os::unix::net::UnixStream;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

use pm_media::decode::service::{DecodeService, MediaSource, ServiceConfig, SessionGuard};
use pm_media::elsewhere::Sound;
use pm_media::frame::DecodedFrame;
use pm_media::image::StillImage;
use pm_media::pool::FramePool;
use pm_media::{MediaError, image, probe};
use serde_json::Value;

use super::{Ask, Film, INSIDE, No, Picture, Rest, Rows, all_of, hear, planes, say};
use crate::Stop;
use crate::contract::{Asset, Hash, Manifest};

/// Decoded frames kept for whoever asks for them next, in bytes.
const KEPT: usize = 256 << 20;

type Answer<T> = std::result::Result<T, No>;

/// Opened once, by whoever asks first.
type Movie = OnceLock<Answer<Arc<MediaSource>>>;

struct Opener {
    folder: PathBuf,
    service: &'static DecodeService,
    movies: Mutex<HashMap<Hash, Arc<Movie>>>,
    frames: Open<Frames>,
    sounds: Open<Sound>,
}

/// What is open, by the drawer's number.
type Open<T> = Mutex<HashMap<u64, Arc<Mutex<T>>>>;

struct Frames {
    decoder: SessionGuard<'static>,
    /// Which frame of the movie each sample is.
    shown: HashMap<usize, usize>,
}

/// Answers what is asked on `links` about the files of `folder`, until the
/// other side is gone. FFmpeg opens only what the Mac read as a movie, as the
/// container it was there.
pub fn serve(folder: &Path, links: Vec<UnixStream>) -> std::result::Result<(), Stop> {
    let mut containers = HashMap::new();
    for asset in Manifest::open(folder)?.assets.values() {
        if let Asset::File { file, reads } = asset
            && let Some(Value::String(container)) = reads.get("container")
        {
            containers.insert(file.path(folder), container.clone());
        }
    }
    pm_media::ff::open_only_as(Box::new(move |path| containers.get(path).cloned()));
    let service = DecodeService::new(ServiceConfig {
        cache_bytes: KEPT,
        ..Default::default()
    });
    let opener = Opener {
        folder: folder.to_owned(),
        // It stays as long as the process, which does nothing else.
        service: Box::leak(Box::new(service)),
        movies: Mutex::default(),
        frames: Mutex::default(),
        sounds: Mutex::default(),
    };
    std::thread::scope(|threads| {
        for mut link in links {
            let opener = &opener;
            threads.spawn(move || while opener.next(&mut link).is_ok() {});
        }
    });
    Ok(())
}

/// A panic under one of these ends the work, not what it holds.
fn lock<T: ?Sized>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What `work` gives. A file that has a reader panic is one that doesn't read.
fn whole<T>(work: impl FnOnce() -> pm_media::Result<T>) -> Answer<T> {
    let done = catch_unwind(AssertUnwindSafe(work));
    done.unwrap_or_else(|_| Err(MediaError::decode("its reader panicked"))).map_err(No::from)
}

fn opened<T>(all: &Open<T>, number: u64) -> pm_media::Result<Arc<Mutex<T>>> {
    lock(all).get(&number).cloned().ok_or_else(|| MediaError::invalid("nothing open by that number"))
}

impl Opener {
    fn path(&self, file: &Hash) -> PathBuf {
        file.path(&self.folder)
    }

    /// A movie, read once.
    fn movie(&self, file: &Hash) -> Answer<Arc<MediaSource>> {
        let place = lock(&self.movies).entry(file.clone()).or_default().clone();
        place.get_or_init(|| whole(|| MediaSource::open(&self.path(file)))).clone()
    }

    /// Hears one question and answers it.
    fn next(&self, link: &mut UnixStream) -> Result<()> {
        match hear(link)? {
            Ask::Movie(file) => {
                let film = self.movie(&file).map(|movie| Film {
                    rest: Rest::of(&movie.probe),
                    probe: movie.probe.clone(),
                    index: Some((*movie.index).clone()),
                    extradata: movie.extradata.clone(),
                });
                say(link, &film)
            }
            Ask::Probe(file) => {
                let film = whole(|| probe::probe(&self.path(&file))).map(|probed| Film {
                    rest: Rest::of(&probed.probe),
                    probe: probed.probe,
                    index: probed.index,
                    extradata: vec![],
                });
                say(link, &film)
            }
            Ask::Animation(file) => say(link, &whole(|| image::animation(&self.path(&file)))),
            Ask::GainMap(file) => say(link, &whole(|| image::has_gain_map(&self.path(&file)))),
            Ask::Still(file, rendition) => {
                let read = || image::read_with(&self.path(&file), &FramePool::new(0), rendition);
                still(link, whole(read))
            }
            Ask::StillOf(length) => {
                if length > INSIDE {
                    return Err(ErrorKind::InvalidData.into());
                }
                let mut bytes = Vec::new();
                link.take(length as u64).read_to_end(&mut bytes)?;
                still(link, whole(|| image::read_bytes(&bytes, &FramePool::new(0))))
            }
            Ask::Frames { file, purpose, prefer, as_number } => {
                let decoder = self.movie(&file).and_then(|movie| {
                    let decoder =
                        whole(|| self.service.session_with(&movie, as_number, purpose, prefer))?;
                    let info = decoder.info();
                    let frames = movie.index.frames.iter().enumerate();
                    let shown = frames.map(|(n, frame)| (frame.sample, n)).collect();
                    lock(&self.frames).insert(as_number, Arc::new(Mutex::new(Frames { decoder, shown })));
                    Ok(info)
                });
                say(link, &decoder)
            }
            Ask::Frame { of, sample } => {
                let frame = whole(|| {
                    let open = opened(&self.frames, of)?;
                    let Frames { decoder, shown } = &mut *lock(&open);
                    let n = shown.get(&sample).ok_or_else(|| MediaError::invalid("no such frame"))?;
                    decoder.frame(*n)
                });
                match frame {
                    Ok(frame) => {
                        say(link, &Answer::Ok(&*frame.format))?;
                        samples(link, &frame)
                    }
                    Err(no) => say(link, &Answer::<()>::Err(no)),
                }
            }
            Ask::Sound { file, stream, timing, as_number } => {
                let sound = whole(|| {
                    let sound = pm_audio::source::sound(&self.path(&file), stream, timing)?;
                    let facts = (sound.info.clone(), sound.lead);
                    lock(&self.sounds).insert(as_number, Arc::new(Mutex::new(sound)));
                    Ok(facts)
                });
                say(link, &sound)
            }
            Ask::Seek { of, to } => {
                let sought = whole(|| lock(&*opened(&self.sounds, of)?).samples.seek_anchored(to));
                say(link, &sought)
            }
            Ask::Read { of, frames } => {
                let read = whole(|| {
                    let open = opened(&self.sounds, of)?;
                    let sound = &mut *lock(&open);
                    let mut channels = vec![vec![]; sound.info.channels()];
                    let n = sound.samples.read(&mut channels, frames)?;
                    Ok((n, channels))
                });
                let (n, channels) = match read {
                    Ok(read) => read,
                    Err(no) => return say(link, &Answer::<usize>::Err(no)),
                };
                say(link, &Answer::Ok(n))?;
                let values = channels.iter().flatten().flat_map(|value| value.to_le_bytes());
                link.write_all(&values.collect::<Vec<u8>>())
            }
            Ask::Close(number) => {
                lock(&self.frames).remove(&number);
                lock(&self.sounds).remove(&number);
                say(link, &())
            }
            Ask::Shader(request, time) => {
                say(link, &pm_glsl::compiler::default_pool().run(*request, time))
            }
        }
    }
}

fn still(link: &mut UnixStream, read: Answer<StillImage>) -> Result<()> {
    let still = match read {
        Ok(still) => still,
        Err(no) => return say(link, &Answer::<Picture>::Err(no)),
    };
    let picture = Picture {
        samples: (*still.frame.format).clone(),
        format: still.format,
        backend: still.backend,
        bit_depth: still.bit_depth,
        float: still.float,
        icc: still.color.icc.clone(),
        color: still.color,
        orientation: still.orientation,
        oriented: still.oriented,
    };
    say(link, &Answer::Ok(picture))?;
    samples(link, &still.frame)
}

/// Sends what `frame` shows, plane by plane.
fn samples(link: &UnixStream, frame: &DecodedFrame) -> Result<()> {
    // One the drawer wouldn't take either: this side has said its kind.
    if planes(&frame.format).is_none() {
        return Err(ErrorKind::InvalidData.into());
    }
    let sent = frame.with_planes(|planes| {
        planes.iter().try_for_each(|plane| {
            let rows = Rows {
                at: plane.ptr.cast_mut(),
                stride: plane.stride,
                row: plane.desc.width * plane.desc.format.bytes(),
                rows: plane.desc.height,
            };
            // SAFETY: the frame's own rows, which are only read here.
            unsafe { all_of(link, &rows, libc::writev) }
        })
    });
    sent.map_err(std::io::Error::other)?
}
