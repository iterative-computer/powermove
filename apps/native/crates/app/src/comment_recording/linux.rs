//! The editor's own GPUI frame is the camera. ALSA asks the desktop for
//! the selected input only after the person presses Record.

use super::{Area, CLEARED, NOT_STARTED, Recorder, Shot, lock, point_out};
use crate::dialogs::{DialogId, Field, NativePiece, Surface, WindowId};
use crate::sheets::{OpenSheet, from_surface};
use pm_audio::device::input::{self, Microphone};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(super) const NO_MIC: &str =
    "Can’t use this microphone. Check the input and microphone access in Sound settings.";
pub(super) const NO_CARD: &str = "Recording needs a graphics card with an available NVIDIA H.264 encoder.";
pub(super) type Frames = Arc<Mutex<Option<image::RgbaImage>>>;

pub(crate) struct Ready {
    parts: tempfile::TempDir,
    microphone: Option<Microphone>,
}

/// Exercise the same H.264 encoder with one synthetic frame, before asking
/// for a microphone. Just listing encoders doesn't say if a card is present.
fn encoder(ffmpeg: &Path) -> bool {
    let args = [
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "-s",
        "320x180",
        "-i",
        "/dev/zero",
        "-frames:v",
        "1",
        "-c:v",
        super::VIDEO[0],
        "-pix_fmt",
        "yuv420p",
        "-f",
        "null",
        "-",
    ]
    .map(std::ffi::OsStr::new);
    super::run(ffmpeg, &args).is_ok()
}

pub(crate) async fn prepare(
    ffmpeg: PathBuf,
    window: &pm_shell::OsWindowRef,
    tokens: &pm_design::Tokens,
    executor: gpui::BackgroundExecutor,
) -> Result<Option<Ready>, String> {
    let inputs = executor
        .spawn(async move {
            if !encoder(&ffmpeg) {
                return Err(NO_CARD);
            }
            Ok(input::inputs())
        })
        .await?;
    let parts = tempfile::tempdir().map_err(|_| NOT_STARTED)?;
    #[cfg(debug_assertions)]
    if super::silent() {
        silent_voice(parts.path(), super::LONGEST as usize)?;
        return Ok(Some(Ready {
            parts,
            microphone: None,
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
        let mut take = Self::film(ffmpeg, shot, ready.parts, ready.microphone, move |_| {
            lock(&next).take()
        })?;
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
