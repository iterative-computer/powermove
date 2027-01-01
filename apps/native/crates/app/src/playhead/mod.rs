//! The timeline playhead's CALayers, driven by the display link (S3: no GPUI
//! repaint while playing): pm-design's `playhead` (v1's accent hairline with
//! a `panel` halo so it reads over strips of any hue, under a pin resting on
//! the foot of the ruler, as the paused timeline draws it).
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub(crate) use mac::*;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub(crate) use drawn::*;

type Rect = gpui::Bounds<gpui::Pixels>;

pub(crate) struct EasingOverlay {
    pub popup: Rect,
    pub button: Option<Rect>,
    pub line: Option<Rect>,
}


impl AudioMeter {
    fn reset_clips(&mut self, reset_gen: u64) {
        if self.reset_gen != reset_gen {
            self.reset_gen = reset_gen;
            for m in &mut self.meters {
                m.clear_clip();
            }
        }
    }

    fn sample(&mut self, peaks: Option<[f64; 2]>, playing: bool) {
        use std::time::Instant;

        let now = Instant::now();
        let dt = self
            .sampled
            .replace(now)
            .map_or(0., |at| now.duration_since(at).as_secs_f64().min(0.25));
        let active_peaks = peaks.filter(|p| playing || p[0].abs() > 0. || p[1].abs() > 0.);
        for (i, meter) in self.meters.iter_mut().enumerate() {
            if let Some(p) = active_peaks {
                let _ = meter.step(p[i], 0., dt);
            } else {
                meter.peak_db = -120.;
                let _ = meter.step(0., 0., dt);
            }
        }
    }
}
