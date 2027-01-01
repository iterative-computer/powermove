//! The editor's own GPUI frame is the camera. ALSA asks the desktop for
//! the selected input only after the person presses Record.

use super::{Area, CLEARED, NOT_STARTED, Recorder, Shot, lock, point_out};
use crate::dialogs::{DialogId, Field, NativePiece, Surface, WindowId};
use crate::sheets::{OpenSheet, from_surface};
use pm_audio::device::input::{self, Microphone};
use pm_builtins::delivery::openh264;
use pm_export::Error;
use pm_export::movie::recording::Recording;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

pub(super) const NO_MIC: &str =
    "Can’t use this microphone. Check the input and microphone access in Sound settings.";
const NEEDS_CODEC: &str = "Recording needs the OpenH264 codec. Turn it on in Export.";
pub(super) type Frames = Arc<Mutex<Option<image::RgbaImage>>>;

pub(crate) struct Ready {
    parts: tempfile::TempDir,
    microphone: Option<Microphone>,
    video: Video,
}

pub(super) struct Video {
    writer: Recording,
    profile: Option<PathBuf>,
}

fn failure(error: Error) -> String {
    match error {
        Error::NeedsOpenH264 => NEEDS_CODEC.into(),
        Error::OpenH264(message) => message,
        _ => super::NOT_SAVED.into(),
    }
}

fn writer(
    path: &Path,
    size: (u32, u32),
    bits: u32,
    profile: Option<PathBuf>,
) -> Result<Recording, String> {
    let rate = pm_time::Rate::integer(i64::from(super::FPS)).unwrap();
    Recording::open(path, size, rate, bits, move || {
        let Some(profile) = profile.as_deref() else {
            // Headless checks may supply a loaded library, never a download.
            #[cfg(test)]
            return Ok(());
            #[cfg(not(test))]
            return Err(Error::NeedsOpenH264);
        };
        openh264::prepare(profile, &AtomicBool::new(false), &|_| {}).map_err(|error| {
            if openh264::enabled(profile) {
                error
            } else {
                Error::NeedsOpenH264
            }
        })
    })
    .map_err(failure)
}

impl Video {
    pub(super) fn open(dir: &Path, shot: Shot, profile: Option<PathBuf>) -> Result<Self, String> {
        let size = super::dimensions(shot.area.w, shot.area.h);
        let writer = writer(&dir.join("picture.mp4"), size, 1_600_000, profile.clone())?;
        Ok(Self { writer, profile })
    }

    pub(super) fn size(&self) -> (u32, u32) {
        self.writer.size()
    }

    pub(super) fn write(&mut self, rgba: &[u8]) -> Result<(), String> {
        self.writer.write(rgba).map_err(failure)
    }

    pub(super) fn finish(self, ffmpeg: &Path) -> Result<(), String> {
        self.finish_under(ffmpeg, super::FITS)
    }

    fn finish_under(self, ffmpeg: &Path, limit: u64) -> Result<(), String> {
        let (w, h) = self.size();
        let take = self.writer.finish().map_err(failure)?;
        let seconds = take.report.frames as f64 / f64::from(super::FPS);
        // Leave room for the AAC track and the index. A longer take may
        // need a second pass, with exactly the same choice of encoder.
        let budget = limit as f64 * 0.9 - seconds * super::AUDIO_BITS / 8.;
        if take.report.bytes as f64 <= budget {
            return Ok(());
        }
        let bits = (budget * 8. / seconds).max(150_000.) as u32;
        let small = take.path.with_extension("small.mp4");
        let mut compressed = writer(&small, (w, h), bits, self.profile)?;
        let mut decoder = Command::new(ffmpeg)
            .args(["-v", "error", "-nostdin", "-i"])
            .arg(&take.path)
            .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| super::NOT_SAVED)?;
        let result = (|| {
            let mut pipe = decoder.stdout.take().ok_or(super::NOT_SAVED)?;
            let mut rgba = vec![0; w as usize * h as usize * 4];
            for _ in 0..take.report.frames {
                pipe.read_exact(&mut rgba).map_err(|_| super::NOT_SAVED)?;
                compressed.write(&rgba).map_err(failure)?;
            }
            Ok::<_, String>(())
        })();
        let ended = decoder.wait().is_ok_and(|s| s.success());
        result?;
        if !ended {
            return Err(super::NOT_SAVED.into());
        }
        compressed.finish().map_err(failure)?;
        std::fs::rename(small, take.path).map_err(|_| super::NOT_SAVED.into())
    }
}

pub(crate) async fn prepare(
    profile: Option<PathBuf>,
    shot: Option<Shot>,
    window: &pm_shell::OsWindowRef,
    tokens: &pm_design::Tokens,
    executor: gpui::BackgroundExecutor,
) -> Result<Option<Ready>, String> {
    let parts = tempfile::tempdir().map_err(|_| NOT_STARTED)?;
    let folder = parts.path().to_owned();
    // The first processor recording can need a download. Do that off
    // the UI thread and before the microphone starts.
    let (video, inputs) = executor
        .spawn(async move {
            let shot = shot.ok_or("The viewer isn’t on screen.")?;
            let video = Video::open(&folder, shot, profile)?;
            Ok::<_, String>((video, input::inputs()))
        })
        .await?;
    #[cfg(debug_assertions)]
    if super::silent() {
        silent_voice(parts.path(), super::LONGEST as usize)?;
        return Ok(Some(Ready {
            parts,
            microphone: None,
            video,
        }));
    }
    if inputs.is_empty() {
        return Err(NO_MIC.into());
    }
    let names = inputs.iter().map(|i| i.name.clone()).collect();
    let form = Surface::sheet(
        DialogId("recordComment".into()),
        WindowId("editor".into()),
        "Record the Viewer and Your Voice",
        vec![Field::new("input", "Microphone", NativePiece::PopUpButton, names)],
        "Record",
    );
    let sheet = OpenSheet::present(from_surface(&form, tokens), window, None);
    let selected = loop {
        match sheet.actions.recv().await.as_deref() {
            Ok("apply") => break sheet.popup("input"),
            Ok("cancel") | Err(_) => break None,
            _ => {}
        }
    };
    sheet.close();
    let Some(index) = selected else { return Ok(None) };
    executor
        .spawn(async move {
            let microphone = inputs
                .get(index)
                .ok_or(NO_MIC)?
                .record(&parts.path().join("voice.wav"))
                .map_err(|_| NO_MIC)?;
            Ok(Some(Ready {
                parts,
                microphone: Some(microphone),
                video,
            }))
        })
        .await
}

#[cfg(any(test, debug_assertions))]
pub(crate) fn silent_voice(dir: &Path, seconds: usize) -> Result<(), String> {
    use pm_audio::offline::{PcmFormat, WavWriter};
    let file = std::fs::File::create(dir.join("voice.wav")).map_err(|_| NOT_STARTED)?;
    let mut wav = WavWriter::new(file, PcmFormat::S16, 1, 44100).map_err(|_| NOT_STARTED)?;
    let silence = vec![0.; 44100];
    for n in 0..seconds {
        wav.write(n as i64 * 44100, &silence).map_err(|_| NOT_STARTED)?;
    }
    wav.finish().map_err(|_| NOT_STARTED)?;
    Ok(())
}

impl Recorder {
    pub(crate) fn start(ffmpeg: PathBuf, shot: Shot, ready: Ready) -> Result<Self, String> {
        // At most one waiting picture. A slow encoder must not delay the
        // editor or accumulate the frames it fell behind by.
        let frames = Frames::default();
        let next = frames.clone();
        let mut take = Self::film(
            ffmpeg,
            shot,
            ready.parts,
            ready.microphone,
            ready.video,
            move |_| lock(&next).take(),
        )?;
        take.frames = Some(frames);
        Ok(take)
    }

    pub(crate) fn capture(&self, window: &gpui::Window, area: Area) {
        let Some(frames) = &self.frames else { return };
        if self.began.elapsed() < CLEARED || lock(frames).is_some() {
            return;
        }
        let Ok(frame) = window.render_to_image() else {
            return;
        };
        let scale = f64::from(window.scale_factor());
        let pixel = |point: f64| (point * scale).round() as u32;
        // The captured surface includes the frame's shadow. Element
        // bounds and the pointer have their origin inside it.
        let margin = window.outer_margin();
        let x = pixel(area.x + f64::from(f32::from(margin.left)));
        let y = pixel(area.y + f64::from(f32::from(margin.top)));
        let (w, h) = (pixel(area.w), pixel(area.h));
        // Never substitute another panel or the desktop for a hidden viewer.
        if w == 0 || h == 0 || x + w > frame.width() || y + h > frame.height() {
            return;
        }
        let mut crop = image::imageops::crop_imm(&frame, x, y, w, h).to_image();
        let mouse = window.mouse_position();
        point_out(
            &mut crop,
            area,
            [f32::from(mouse.x) as f64, f32::from(mouse.y) as f64],
        );
        *lock(frames) = Some(crop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shot() -> Shot {
        Shot {
            window: 0,
            area: Area {
                x: 0.,
                y: 0.,
                w: 320.,
                h: 180.,
            },
        }
    }

    #[test]
    fn recording_with_the_codec_off_uses_a_card_or_names_the_codec() {
        let dir = tempfile::tempdir().unwrap();
        openh264::set_enabled(dir.path(), false).unwrap();
        match Video::open(dir.path(), shot(), Some(dir.path().to_owned())) {
            Ok(_) => (),
            Err(message) => assert_eq!(message, NEEDS_CODEC),
        }
    }

    #[test]
    fn a_long_take_can_go_through_the_encoder_again() {
        let Some((ffmpeg, _)) = crate::pro_media::ffmpeg() else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let mut video = Video::open(dir.path(), shot(), None).unwrap();
        for i in 0..15 {
            video
                .write(&[i * 8, 45, 220, 255].repeat(320 * 180))
                .unwrap();
        }
        video.finish_under(&ffmpeg, 1).unwrap();
        let probe = pm_media::probe::probe(&dir.path().join("picture.mp4"))
            .unwrap()
            .probe;
        assert_eq!(probe.duration_us, Some(1_000_000));
    }
}
