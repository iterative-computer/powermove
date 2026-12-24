//! A clip's shots and transitions (`pm_mcp::structure`), kept with its media.
//!
//! Reading them decodes the whole clip, so it is done once per file: when a
//! video is imported, in the background, else on the first call. They are
//! named by the media's content (as transcripts are) and by how its footage
//! is interpreted, in `<profile>/media-cache/shots`. A window of a clip is
//! answered from the whole clip's when those are as fine.
//!
//! The background read waits while the viewer plays or anything exports, and
//! does not start on battery. A call for the clip it is on waits for it.
use pm_mcp::{
    media_tools::{Structure, StructureShot},
    structure::{Boundary, Look, Transition, assemble, boundaries, look, refine_cut},
};
use pm_media::interpret::Interpretation;
use pm_protocol::snapshot::SourceFit;
use pm_protocol::common::{Size, Ticks};
use pm_transcribe::priority::{Class, Job};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, OnceLock, mpsc},
    time::{Duration, Instant, SystemTime},
};

/// Bump when the reading changes: earlier files are read again.
const VERSION: u32 = 1;
/// Shots whose faces and text are read.
const READ: usize = 120;
const SMALL: (u32, u32) = (64, 36);
pub type Rgba = (Vec<u8>, u32, u32);

/// A source file and how it is read.
#[derive(Clone, PartialEq)]
pub struct Footage {
    pub path: PathBuf,
    pub interpretation: Option<Interpretation>,
    pub sequence: bool,
}

impl Footage {
    /// The file at `path` as its asset `record` says it is read.
    pub fn new(path: PathBuf, record: Option<&pm_model::Node>) -> Self {
        Self {
            path,
            interpretation: record.and_then(pm_render::footage::interpretation),
            sequence: record.is_some_and(pm_render::footage::is_sequence),
        }
    }
}

/// Frames of one source, read with one renderer.
pub struct Frames {
    renderer: pm_render::Renderer,
    footage: Footage,
}
impl Frames {
    pub fn open(footage: Footage) -> Result<Self, String> {
        let renderer = pm_render::Renderer::headless().map_err(|e| e.to_string())?;
        Ok(Self { renderer, footage })
    }
    /// The frames at `times` (source seconds), straight alpha. `go` is asked
    /// between reads: once it says no, the frames read by then come back.
    pub fn read(&mut self, times: &[f64], (width, height): (u32, u32), go: &dyn Fn() -> bool) -> Result<Vec<Rgba>, String> {
        let size = Size::new(width, height);
        let tick = |s: &f64| Ticks::saturating_from_i128((s * pm_protocol::common::TICKS_PER_SECOND as f64).round() as i128);
        let straight = |mut pixels: Vec<u8>| {
            for px in pixels.chunks_exact_mut(4) {
                let a = u32::from(px[3]);
                if a > 0 && a < 255 {
                    for c in &mut px[..3] {
                        *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
                    }
                }
            }
            (pixels, width, height)
        };
        let Footage { path, interpretation, sequence } = &self.footage;
        let mut out = Vec::with_capacity(times.len());
        // A batch of frames per readback (w255: the structure read waited on
        // the GPU once per small frame, hundreds of times a clip); a batch
        // that fails is read a frame at a time.
        for chunk in times.chunks(pm_render::Renderer::source_batch_limit(size).max(1)) {
            if !go() {
                break;
            }
            let at: Vec<Ticks> = chunk.iter().map(tick).collect();
            match self.renderer.source_rgba8_batch(path, &at, size, SourceFit::Stretch, interpretation.as_ref(), *sequence) {
                Ok(frames) if frames.len() == chunk.len() => out.extend(frames.into_iter().map(straight)),
                _ => {
                    for &time in &at {
                        if !go() {
                            break;
                        }
                        out.push(straight(
                            self.renderer
                                .source_rgba8_export(path, time, size, SourceFit::Stretch, interpretation.as_ref(), *sequence)
                                .map_err(|e| e.to_string())?,
                        ));
                    }
                }
            }
        }
        Ok(out)
    }
}

/// Readers open at once, and how long an unused one is kept: a reel looks at
/// some thirty moments of one clip, and each reader brings a renderer up and
/// opens the file before it reads.
const READERS: usize = 3;
const READER_REST: Duration = Duration::from_secs(10);
/// The file as it was when a reader opened it: one written again is opened
/// again.
type Written = (u64, Option<SystemTime>);
struct Readers {
    /// Open, resting ones included.
    open: usize,
    resting: Vec<(Frames, Written, Instant)>,
    /// [`rest`] is running.
    closing: bool,
}
static READING: (Mutex<Readers>, Condvar) = (Mutex::new(Readers { open: 0, resting: vec![], closing: false }), Condvar::new());
fn readers() -> std::sync::MutexGuard<'static, Readers> {
    READING.0.lock().unwrap_or_else(|e| e.into_inner())
}
/// [`Frames::read`] with a reader that is kept a little while for the next
/// call on the same footage.
pub fn read_frames(footage: Footage, times: &[f64], size: (u32, u32), go: &dyn Fn() -> bool) -> Result<Vec<Rgba>, String> {
    /// A place among the readers, given back whatever happens.
    struct Place(Option<(Frames, Written)>);
    impl Drop for Place {
        fn drop(&mut self) {
            let mut readers = readers();
            match self.0.take() {
                Some((frames, written)) => {
                    if !readers.closing {
                        readers.closing = std::thread::Builder::new().name("pm-readers".into()).spawn(rest).is_ok();
                    }
                    readers.resting.push((frames, written, Instant::now()));
                }
                None => readers.open -= 1,
            }
            READING.1.notify_all();
        }
    }
    let written = std::fs::metadata(&footage.path).map_or((0, None), |m| (m.len(), m.modified().ok()));
    let mut place = {
        let mut readers = readers();
        loop {
            if let Some(i) = readers.resting.iter().position(|(f, w, _)| f.footage == footage && *w == written) {
                let (frames, written, _) = readers.resting.swap_remove(i);
                break Place(Some((frames, written)));
            }
            if readers.open < READERS {
                readers.open += 1;
                break Place(None);
            }
            if !readers.resting.is_empty() {
                let other = readers.resting.remove(0);
                drop(readers);
                drop(other);
                break Place(None);
            }
            readers = READING.1.wait(readers).unwrap_or_else(|e| e.into_inner());
        }
    };
    let mut frames = match place.0.take() {
        Some((frames, _)) => frames,
        None => Frames::open(footage)?,
    };
    let out = frames.read(times, size, go)?;
    place.0 = Some((frames, written));
    Ok(out)
}
/// Closes readers as they have rested long enough, until none rests.
fn rest() {
    loop {
        std::thread::sleep(READER_REST / 4);
        let mut readers = readers();
        let (keep, done): (Vec<_>, Vec<_>) = std::mem::take(&mut readers.resting).into_iter().partition(|r| r.2.elapsed() < READER_REST);
        readers.open -= done.len();
        readers.resting = keep;
        readers.closing = !readers.resting.is_empty();
        let over = !readers.closing;
        drop(readers);
        READING.1.notify_all();
        drop(done);
        if over {
            return;
        }
    }
}

/// The shots of `footage` over source seconds `start`–`end`.
pub fn read(profile: &Path, footage: &Footage, start: f64, end: f64) -> Result<Structure, String> {
    let duration = whole(footage);
    let key = content(profile, footage);
    if let (Some(duration), Some(key)) = (duration, &key) {
        let all = start < 0.05 && end > duration - 0.05;
        let kept = if all { Some(once(profile, footage, key, duration, None)?) } else { load(profile, key) };
        if let Some(kept) = kept
            && kept.step <= step(end - start) * 1.5
        {
            return Ok(within(&kept, start, end));
        }
    }
    scan(footage, start, end, &|| {})
}
/// The clip's own length, when its times are the file's (footage conformed
/// to another rate has its own).
fn whole(footage: &Footage) -> Option<f64> {
    if footage.sequence || footage.interpretation.as_ref().is_some_and(|i| i.frame_rate.is_some()) {
        return None;
    }
    let probe = pm_media::probe::probe(&footage.path).ok()?.probe;
    probe.video.as_ref()?;
    probe.duration_us.map(|us| us as f64 / 1e6)
}
fn step(span: f64) -> f64 {
    (span / 720.).max(0.25)
}

fn content(profile: &Path, footage: &Footage) -> Option<String> {
    let content = crate::transcripts::shared(profile).content(&footage.path).ok()?;
    let read_as = blake3::hash(format!("{:?}", footage.interpretation).as_bytes()).to_hex();
    Some(format!("{content}.{}.{VERSION}", &read_as[..12]))
}
fn file(profile: &Path, key: &str) -> PathBuf {
    crate::media::cache_root(profile).join("shots").join(format!("{key}.json"))
}
fn load(profile: &Path, key: &str) -> Option<Structure> {
    serde_json::from_slice(&std::fs::read(file(profile, key)).ok()?).ok()
}
fn store(profile: &Path, key: &str, shots: &Structure) {
    let to = file(profile, key);
    let staged = to.with_extension(format!("{}.tmp", std::process::id()));
    let saved = std::fs::create_dir_all(to.parent().unwrap_or(profile))
        .and_then(|()| std::fs::write(&staged, serde_json::to_vec(shots)?))
        .and_then(|()| std::fs::rename(&staged, &to));
    if let Err(e) = saved {
        let _ = std::fs::remove_file(&staged);
        eprintln!("[shots] not kept: {e}");
    }
}

/// Clips being read now: a second call for one waits for the first, and a
/// background read rises while one does.
type Jobs = Mutex<HashMap<String, Arc<(Mutex<()>, Arc<Job>)>>>;
fn jobs() -> &'static Jobs {
    static JOBS: OnceLock<Jobs> = OnceLock::new();
    JOBS.get_or_init(Jobs::default)
}
/// Someone else waits for the clip a background read is on.
fn wanted(key: &str) -> bool {
    jobs().lock().is_ok_and(|j| j.get(key).is_some_and(|j| Arc::strong_count(j) > 2))
}
/// The whole clip's shots: kept, or read now and kept. `pause` holds a
/// background read.
fn once(profile: &Path, footage: &Footage, key: &str, duration: f64, pause: Option<&dyn Fn()>) -> Result<Structure, String> {
    let job = jobs().lock().map_err(|e| e.to_string())?.entry(key.to_owned()).or_insert_with(|| Arc::new((Mutex::new(()), Job::new(Class::Utility)))).clone();
    if pause.is_none() {
        job.1.set(Class::Waited);
    }
    let turn = job.0.lock().unwrap_or_else(|e| e.into_inner());
    let rising = pause.map(|_| job.1.enter());
    let out = match load(profile, key) {
        Some(kept) => Ok(kept),
        None => scan(footage, 0., duration, pause.unwrap_or(&|| {})).inspect(|shots| store(profile, key, shots)),
    };
    drop((rising, turn));
    if let Ok(mut jobs) = jobs().lock()
        && Arc::strong_count(&job) == 2
    {
        jobs.remove(key);
    }
    out
}

/// Reads the shots of imported videos in the background, in import order.
pub fn prepare(profile: &Path, clips: Vec<Footage>) {
    static QUEUE: OnceLock<mpsc::Sender<(PathBuf, Footage)>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<(PathBuf, Footage)>();
        let _ = std::thread::Builder::new().name("pm-shots".into()).spawn(move || {
            crate::transcripts::set_thread_qos();
            for (profile, footage) in rx {
                if crate::transcripts::on_battery() {
                    continue;
                }
                if let (Some(duration), Some(key)) = (whole(&footage), content(&profile, &footage)) {
                    let service = crate::transcripts::shared(&profile);
                    let pause = || {
                        while service.busy() && !wanted(&key) {
                            std::thread::sleep(Duration::from_millis(100));
                        }
                    };
                    let _ = once(&profile, &footage, &key, duration, Some(&pause));
                }
            }
        });
        tx
    });
    for clip in clips {
        let _ = queue.send((profile.to_owned(), clip));
    }
}

/// Small frames at about four a second (fewer on long windows) compared with
/// each other, then the faces and text on each shot from two larger frames
/// inside it (w251). `pause` holds a background read.
fn scan(footage: &Footage, start: f64, end: f64, pause: &dyn Fn()) -> Result<Structure, String> {
    let began = Instant::now();
    let step = step(end - start);
    let times: Vec<f64> = (0..).map(|i| start + i as f64 * step).take_while(|t| *t < end - 1e-3).collect();
    if times.len() < 2 {
        return Err("The window is too short to read its structure.".into());
    }
    let mut frames = Frames::open(footage.clone())?;
    let go = || {
        pause();
        true
    };
    let looks: Vec<Look> = frames.read(&times, SMALL, &go)?.iter().map(|(p, w, h)| look(p, *w, *h)).collect();
    if looks.len() != times.len() {
        return Err("Engine did not return every requested media frame".into());
    }
    let looked = began.elapsed();
    let video = pm_media::probe::probe(&footage.path).ok().and_then(|p| p.probe.video);
    let fps = video
        .as_ref()
        .and_then(|v| v.nominal_rate.as_ref())
        .map(|r| r.rate.num() as f64 / r.rate.den() as f64)
        .filter(|f| *f > 1.)
        .unwrap_or(30.);
    // Each hard cut narrowed to the frame (a card's first frame is the
    // card's, never the shot before): a few more small frames per cut.
    let mut found = boundaries(&times, &looks);
    for b in found.iter_mut().filter(|b| b.kind == Transition::Cut).take(400) {
        *b = refine_cut(b, 1. / fps, |t| frames.read(&[t], SMALL, &go).ok()?.first().map(|(p, w, h)| look(p, *w, *h)));
        // On the frame grid, at the new shot's first frame: the old shot
        // ends where the new one starts (w263: the old shot's end was its
        // last frame's start, a frame before the next shot, so a split
        // between the two, or at their midpoint, landed a frame early).
        let frame = |t: f64| (t * fps + 1e-6).floor() / fps;
        let (a, z) = (frame(b.start), frame(b.end));
        let at = if z > a { z } else { a + 1. / fps };
        *b = Boundary { kind: b.kind, start: at, end: at };
    }
    let refined = began.elapsed();
    let shots = assemble(&times, &looks, &found, start, end);
    // Faces and text on each shot, from frames at a third and two thirds of
    // it, at the picture's shape as it plays (a phone clip turned 90° reads
    // taller than wide; squashed, Vision finds no face in it).
    let (w, h) = video.as_ref().map_or((16., 9.), |v| {
        let (w, h) = (v.width as f64, v.height as f64);
        if (v.rotation.unwrap_or(0.).abs() % 180. - 90.).abs() < 1. { (h, w) } else { (w, h) }
    });
    let k = (384f64.powi(2) / (w * h).max(1.)).sqrt();
    let size = (((w * k / 2.).round().max(8.) as u32) * 2, ((h * k / 2.).round().max(8.) as u32) * 2);
    let probes: Vec<f64> = shots
        .iter()
        .take(READ)
        .flat_map(|s| [s.start + (s.end - s.start) / 3., s.start + 2. * (s.end - s.start) / 3.])
        .collect();
    let big = if probes.is_empty() { vec![] } else { frames.read(&probes, size, &go).unwrap_or_default() };
    let read = big.len() == probes.len();
    let texts = if read { crate::faces::text(&big) } else { vec![] };
    let shots: Vec<_> = shots
        .into_iter()
        .enumerate()
        .map(|(i, shot)| {
            let here = read && i < READ;
            StructureShot {
                faces: here.then(|| crate::faces::detect(&big[2 * i..2 * i + 2])),
                // The text both frames show (a card holds still; a caption
                // over moving footage changes): the frame with less of it.
                text: here.then(|| {
                    let (a, b) = (&texts[2 * i], &texts[2 * i + 1]);
                    let area = |v: &Vec<[f64; 4]>| v.iter().map(|r| (r[2] - r[0]) * (r[3] - r[1])).sum::<f64>();
                    if area(a) <= area(b) { a.clone() } else { b.clone() }
                }),
                shot,
            }
        })
        .collect();
    let ms = |d: Duration| d.as_millis() as u64;
    crate::diag::line(serde_json::json!({"shots":shots.len(),"span":end - start,"framesMs":ms(looked),
        "cutsMs":ms(refined - looked),"facesMs":ms(began.elapsed() - refined)}));
    Ok(Structure { step, boundaries: found, shots })
}

/// The part of a clip's shots inside `start`–`end`. A shot the window cuts
/// into has no transition on that side.
fn within(all: &Structure, start: f64, end: f64) -> Structure {
    let inside = |b: &Boundary| b.start >= start && b.end <= end;
    Structure {
        step: all.step,
        boundaries: all.boundaries.iter().filter(|b| inside(b)).cloned().collect(),
        shots: all
            .shots
            .iter()
            .filter(|s| s.shot.end > start && s.shot.start < end)
            .cloned()
            .map(|mut s| {
                s.shot.start = s.shot.start.max(start);
                s.shot.end = s.shot.end.min(end);
                s.shot.opened = s.shot.opened.filter(&inside);
                s.shot.closed = s.shot.closed.filter(&inside);
                s
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_mcp::structure::Shot;

    #[test]
    fn a_window_is_the_part_of_the_clip_inside_it() {
        let cut = |t: f64| Boundary { kind: Transition::Cut, start: t, end: t };
        let shot = |start: f64, end: f64, opened: Option<f64>, closed: Option<f64>| StructureShot {
            shot: Shot { start, end, opened: opened.map(cut), closed: closed.map(cut), motion: 0., luma: 0.5, black: false },
            faces: None,
            text: None,
        };
        let all = Structure {
            step: 0.25,
            boundaries: vec![cut(4.), cut(9.)],
            shots: vec![shot(0., 4., None, Some(4.)), shot(4., 9., Some(4.), Some(9.)), shot(9., 12., Some(9.), None)],
        };
        let part = within(&all, 5., 10.);
        assert_eq!(part.boundaries, [cut(9.)]);
        let spans: Vec<_> = part.shots.iter().map(|s| (s.shot.start, s.shot.end)).collect();
        assert_eq!(spans, [(5., 9.), (9., 10.)]);
        assert_eq!(part.shots[0].shot.opened, None);
        assert_eq!(part.shots[0].shot.closed, Some(cut(9.)));
        let kept = serde_json::from_slice::<Structure>(&serde_json::to_vec(&all).unwrap()).unwrap();
        assert_eq!(format!("{kept:?}"), format!("{all:?}"));
    }
}
