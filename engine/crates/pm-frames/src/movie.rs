//! The finished video of a folder, made and checked by the export's own code
//! (`pm_export::render`), and what is told about it: numbers and codes only
//! (`docs/engine/whole-video.md`). A name, a path or a sentence never leaves
//! through these lines; the Mac that sent the folder finds the layer, the file
//! and the words again.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use pm_export::render::{
    JobError, Problem, Unrestricted, plan_export_for, run_export_into, sink_for,
};
use pm_export::{CardLacks, Delivered, Error};
use pm_render::{ReadCause, Renderer};
use sha2::{Digest, Sha256};

use crate::{Sent, Stop};

/// Why there is no video. The numbers are fixed: one that is no longer used is
/// not given to something else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Code {
    Cancelled = 1,
    /// The folder is not one this can read.
    Folder = 10,
    /// Settings that do not go together, or that this does not know.
    Settings = 11,
    /// Made on a Mac only: ProRes, Dolby Vision, HEVC with alpha.
    MacOnly = 12,
    /// Something this machine does not draw, or text that was not sent.
    CannotDraw = 20,
    /// A layer whose file is not in the folder.
    NoFile = 21,
    /// A source frame that does not read: the file is damaged.
    Damaged = 22,
    /// A source frame or sound that does not read for another reason.
    Unread = 23,
    /// A file on the Mac isn't the one it was when the export was asked for.
    /// Only the Mac that packs the folder can tell.
    Changed = 24,
    Draw = 30,
    Sound = 31,
    /// One picture took longer than this machine gives it.
    TooSlow = 32,
    /// No card that draws.
    NoCard = 40,
    /// No card that encodes, or its driver is too old.
    NoEncoder = 41,
    NoHevc = 42,
    NoTenBit = 43,
    /// The card does not encode pictures of this size.
    Size = 44,
    /// The card has too little memory for the 3D in it.
    NoRoom = 45,
    /// The machine has too little main memory free for the card's encoder.
    NoMemory = 46,
    Encode = 50,
    DiskFull = 51,
    /// The file could not be written, for another reason than a full disk.
    Write = 52,
    /// The finished file was not what was asked for, and is gone.
    Check = 60,
}

/// Why there is no video, and where in the project.
#[derive(Debug)]
pub struct Stopped {
    pub code: Code,
    /// The export's frame it happened at.
    pub frame: Option<u64>,
    pub places: Vec<Problem>,
    /// In words, for whoever runs this on their own machine.
    pub words: String,
}

impl Stopped {
    pub fn new(code: Code, words: impl Into<String>) -> Self {
        Self {
            code,
            frame: None,
            places: vec![],
            words: words.into(),
        }
    }
}

impl From<Stop> for Stopped {
    fn from(stop: Stop) -> Self {
        let words = stop.to_string();
        let (code, places) = match stop {
            Stop::Cancelled => (Code::Cancelled, vec![]),
            Stop::Folder(_) => (Code::Folder, vec![]),
            Stop::NoFile(places) => (Code::NoFile, places),
            Stop::CannotDraw(places) => (Code::CannotDraw, places),
            Stop::Changed(_) => (Code::Changed, vec![]),
            Stop::NoRoom(_) => (Code::NoRoom, vec![]),
            Stop::Failed(_) => (Code::Draw, vec![]),
        };
        Self {
            places,
            ..Self::new(code, words)
        }
    }
}

impl From<JobError> for Stopped {
    fn from(error: JobError) -> Self {
        let words = error.to_string();
        let code = match &error {
            JobError::Cancelled | JobError::Export(Error::Cancelled) => Code::Cancelled,
            JobError::Invalid(_) => Code::Settings,
            JobError::Unsupported(_) => Code::CannotDraw,
            JobError::Unread { cause, .. } => match cause {
                ReadCause::Damaged => Code::Damaged,
                _ => Code::Unread,
            },
            JobError::Render(_) => Code::Draw,
            JobError::Audio(_) => Code::Sound,
            JobError::Export(error) => match error {
                Error::MacOnly(_) => Code::MacOnly,
                Error::InvalidSpec(_) => Code::Settings,
                Error::Card(CardLacks::Encoder) => Code::NoEncoder,
                Error::Card(CardLacks::Hevc) => Code::NoHevc,
                Error::Card(CardLacks::TenBit) => Code::NoTenBit,
                Error::Card(CardLacks::Size) => Code::Size,
                Error::Memory { .. } => Code::NoMemory,
                Error::DiskFull => Code::DiskFull,
                Error::Exists(_) | Error::Io(_) | Error::Mux(_) => Code::Write,
                Error::Verify(_) => Code::Check,
                _ => Code::Encode,
            },
        };
        let (frame, places) = match error {
            JobError::Unsupported(places) => (None, places),
            JobError::Unread { problem, frame, .. } => (Some(frame), vec![problem]),
            _ => (None, vec![]),
        };
        Self {
            code,
            frame,
            places,
            words,
        }
    }
}

/// Makes the video of `sent` at `out`. Sets `cancel` itself when nobody reads
/// `tell` any more.
pub fn make(
    sent: &Sent,
    out: &Path,
    mut renderer: Renderer,
    cancel: &AtomicBool,
    tell: &mut Lines<impl Write + Send>,
) -> Result<Delivered, Stopped> {
    sent.equip(&mut renderer)?;
    let mut job = sent.job.clone();
    job.destination = out.to_owned();
    let plan = plan_export_for(&job, &renderer)?;
    let sink = sink_for(&plan)?;
    tell.line(format_args!("frames {}", plan.spec.frames), cancel);
    let mut told = Instant::now();
    let made = run_export_into(&mut renderer, &job, plan, sink, &Unrestricted, cancel, &mut |p| {
        let done = p.checked.unwrap_or(p.frames_done);
        if done != p.frames && told.elapsed() < EVERY {
            return;
        }
        told = Instant::now();
        let what = if p.checked.is_some() { "checked" } else { "drawn" };
        tell.line(format_args!("{what} {done}"), cancel);
    });
    Ok(made?)
}

/// How often progress is told at most.
const EVERY: Duration = Duration::from_millis(200);
/// How many places of a stop are told at most.
const PLACES: usize = 64;

/// What is told, a line at a time.
pub struct Lines<W>(pub W);

impl<W: Write> Lines<W> {
    fn line(&mut self, line: std::fmt::Arguments<'_>, cancel: &AtomicBool) {
        // Nobody is there for the video either.
        if writeln!(self.0, "{line}").and_then(|()| self.0.flush()).is_err() {
            cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn finished(&mut self, made: &Delivered, cancel: &AtomicBool) {
        let r = &made.report;
        let samples = r.audio.as_ref().map_or(0, |a| a.samples);
        let mix = r.mix.unwrap_or_default();
        let peak = (f64::from(mix.peak) * 1000.0).round();
        self.line(
            format_args!("finished {} {} {samples} {peak} {}", r.bytes, r.frames, mix.overs),
            cancel,
        );
    }

    pub fn stopped(&mut self, stopped: &Stopped, cancel: &AtomicBool) {
        let frame = stopped.frame.map_or("-".into(), |n| n.to_string());
        let nowhere = [Problem::default()];
        let places = match stopped.places.as_slice() {
            [] => nowhere.as_slice(),
            some => &some[..some.len().min(PLACES)],
        };
        for p in places {
            let code = match stopped.code {
                // What a job says of an asset is that it does not read.
                Code::CannotDraw if p.asset.is_some() => Code::Unread,
                code => code,
            } as u8;
            let [composition, layer, asset] =
                [&p.composition, &p.layer, &p.asset].map(|id| short(id.as_deref()));
            self.line(
                format_args!("stopped {code} {frame} {composition} {layer} {asset}"),
                cancel,
            );
        }
    }
}

/// An id as it is told: the first 16 digits of its SHA-256. A project's ids
/// are its own text, and nothing says that they hold no more than an id.
fn short(id: Option<&str>) -> String {
    let Some(id) = id else {
        return "-".into();
    };
    let hash = Sha256::digest(id.as_bytes());
    hash[..8].iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_is_told_in_numbers() {
        let on = |layer: &str| Problem {
            text: "“My secret title” needs C:/secret.mov".into(),
            composition: Some("comp_1".into()),
            layer: Some(layer.into()),
            asset: None,
        };
        let stopped = Stopped::from(JobError::Unread {
            problem: on("layer_1"),
            frame: 19,
            cause: ReadCause::Damaged,
        });
        let (mut out, cancel) = (Lines(vec![]), AtomicBool::new(false));
        out.stopped(&stopped, &cancel);
        out.stopped(&JobError::Export(Error::DiskFull).into(), &cancel);
        let asset = Problem {
            asset: Some("asset_1".into()),
            ..Problem::default()
        };
        out.stopped(&JobError::Unsupported(vec![asset]).into(), &cancel);
        let many = (0..100).map(|n| on(&n.to_string())).collect();
        out.stopped(&JobError::Unsupported(many).into(), &cancel);
        let text = String::from_utf8(out.0).unwrap();
        let lines: Vec<_> = text.lines().collect();
        let composition = short(Some("comp_1"));
        assert_eq!(composition.len(), 16);
        let layer = short(Some("layer_1"));
        assert_eq!(lines[0], format!("stopped 22 19 {composition} {layer} -"));
        assert_eq!(lines[1], "stopped 51 - - - -");
        let asset = short(Some("asset_1"));
        assert_eq!(lines[2], format!("stopped 23 - - - {asset}"));
        assert_eq!(lines.len(), 3 + PLACES);
        assert!(!text.contains("secret"));
        assert!(!cancel.load(Ordering::Relaxed));
    }

    #[test]
    fn nobody_reading_cancels() {
        struct Gone;
        impl Write for Gone {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                Err(std::io::ErrorKind::BrokenPipe.into())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let cancel = AtomicBool::new(false);
        Lines(Gone).line(format_args!("drawn 1"), &cancel);
        assert!(cancel.load(Ordering::Relaxed));
    }
}
