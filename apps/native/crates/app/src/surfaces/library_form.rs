//! S018 typed drafts. Invalid input stays visible and never reaches the kernel.
use super::model::Failure;
use pm_builtins::{MASTERING_PEAKS, RESOLUTIONS};
pub use pm_protocol::color::ProjectOutput;

pub const NAME_ERROR: &str = "Enter a name.";
pub const SIZE_ERROR: &str = "Enter a size from 16 to 8192 pixels.";
pub const FPS_ERROR: &str = "Enter a frame rate from 1 to 240 fps.";
pub const DURATION_ERROR: &str = "Enter a duration up to 1 hour.";
pub const DROP_FRAME_ERROR: &str = "Use colons for timecode at this frame rate.";
pub const LINK_AX: &str = "Lock aspect ratio";
pub const SHEET_TITLE: &str = "New Project";
pub const CUSTOM_PRESET: &str = "Custom";
pub const DEFAULT_MASTERING_PEAK: u16 = 1000;

#[derive(Clone, Debug, PartialEq)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    /// Authored colour string, not a converted/rounded rendering value.
    pub background: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewProject {
    pub name: String,
    pub format: Format,
    /// The project's Output, as Settings › Project › Color sets it.
    pub output: ProjectOutput,
    /// Nits; read only for an HDR output.
    pub mastering_peak: u16,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Validation {
    pub name: Option<&'static str>,
    pub size: Option<&'static str>,
    pub fps: Option<&'static str>,
    pub duration: Option<&'static str>,
}
impl Validation {
    pub fn valid(&self) -> bool {
        self.name.is_none() && self.size.is_none() && self.fps.is_none() && self.duration.is_none()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct NewProjectForm {
    pub name: String,
    pub width: String,
    pub height: String,
    pub fps: String,
    pub duration: String,
    /// The frame rate and duration the sheet opened with, exact, and the
    /// text each shows: left as shown, the exact value is the one created
    /// (2206 frames at 30 fps show `73.53`).
    pub seeded: [(String, f64); 2],
    pub background: String,
    /// SDR unless the person picks HDR; never seeded from the open project.
    pub output: ProjectOutput,
    pub mastering_peak: u16,
    pub preset: Option<usize>,
    /// S018 review answer: inspector Link toggle, initially on.
    pub linked: Option<bool>,
    /// Stale-target guard: the originating window/project generation.
    pub owner: String,
    pub submitting: bool,
}
impl NewProjectForm {
    /// Current format wins; default is supplied by app settings, never invented
    /// in the UI. All names (including Trash) participate in uniquing.
    pub fn new(
        owner: String,
        current: Option<&Format>,
        default: &Format,
        names: &[String],
    ) -> Self {
        let seed = current.unwrap_or(default);
        Self {
            name: unique("Untitled", names),
            width: seed.width.to_string(),
            height: seed.height.to_string(),
            fps: crate::dialogs::number_text(seed.fps),
            duration: crate::dialogs::number_text(seed.duration),
            seeded: [
                (crate::dialogs::number_text(seed.fps), seed.fps),
                (crate::dialogs::number_text(seed.duration), seed.duration),
            ],
            background: seed.background.clone(),
            output: ProjectOutput::Sdr,
            mastering_peak: DEFAULT_MASTERING_PEAK,
            preset: RESOLUTIONS
                .iter()
                .position(|(_, w, h)| *w == seed.width && *h == seed.height),
            linked: Some(true),
            owner,
            submitting: false,
        }
    }
    pub fn choose_preset(&mut self, index: Option<usize>) -> Result<(), Failure> {
        if self.submitting {
            return Err(Failure::Busy);
        }
        if let Some(i) = index {
            let (_, w, h) = RESOLUTIONS.get(i).ok_or(Failure::Stale)?;
            self.width = w.to_string();
            self.height = h.to_string();
        }
        self.preset = index;
        Ok(())
    }
    /// The Output and Mastering Peak pop-ups, by menu index.
    pub fn choose_output(&mut self, output: usize, peak: usize) -> Result<(), Failure> {
        if self.submitting {
            return Err(Failure::Busy);
        }
        self.output = *ProjectOutput::ALL.get(output).ok_or(Failure::Stale)?;
        self.mastering_peak = *MASTERING_PEAKS.get(peak).ok_or(Failure::Stale)?;
        Ok(())
    }
    /// AppKit text notifications call this after native editing. Editing either
    /// dimension always selects Custom, even when it matches a preset exactly.
    pub fn edit_size(&mut self, width: String, height: String) -> Result<(), Failure> {
        if self.submitting {
            return Err(Failure::Busy);
        }
        self.width = width;
        self.height = height;
        self.preset = None;
        Ok(())
    }
    pub fn validation(&self) -> Validation {
        let size_valid = [&self.width, &self.height].iter().all(|s| {
            s.trim()
                .parse::<u32>()
                .is_ok_and(|n| (16..=8192).contains(&n))
        });
        let fps = self.fps_value().filter(|n| (1.0..=240.0).contains(n));
        let duration = fps.and_then(|fps| self.duration_value(fps));
        Validation {
            name: self.name.trim().is_empty().then_some(NAME_ERROR),
            size: (!size_valid).then_some(SIZE_ERROR),
            fps: fps.is_none().then_some(FPS_ERROR),
            // Avoid blaming an untouched duration for an invalid frame rate.
            duration: if self.duration.contains(';')
                && fps.is_some_and(|f| drop_frames(f).is_none())
            {
                Some(DROP_FRAME_ERROR)
            } else {
                (fps.is_some() && !duration.is_some_and(|n| (0.1..=3600.0).contains(&n)))
                    .then_some(DURATION_ERROR)
            },
        }
    }
    pub fn values(&self) -> Option<NewProject> {
        if !self.validation().valid() {
            return None;
        }
        let fps = self.fps_value()?;
        Some(NewProject {
            name: self.name.trim().into(),
            format: Format {
                width: self.width.trim().parse().ok()?,
                height: self.height.trim().parse().ok()?,
                fps,
                duration: self.duration_value(fps)?,
                background: self.background.clone(),
            },
            output: self.output,
            mastering_peak: self.mastering_peak,
        })
    }
    /// The frame rate: as it opened while its text is, else as typed.
    fn fps_value(&self) -> Option<f64> {
        let (shown, exact) = &self.seeded[0];
        if self.fps.trim() == shown {
            Some(*exact)
        } else {
            finite(&self.fps)
        }
    }
    /// The duration: as it opened while its text is, else as typed.
    fn duration_value(&self, fps: f64) -> Option<f64> {
        let (shown, exact) = &self.seeded[1];
        if self.duration.trim() == shown {
            Some(*exact)
        } else {
            parse_duration(&self.duration, fps)
        }
    }
    pub fn can_create(&self) -> bool {
        !self.submitting && self.values().is_some()
    }
}

fn finite(s: &str) -> Option<f64> {
    s.trim().parse::<f64>().ok().filter(|n| n.is_finite())
}

/// Seconds or HH:MM:SS:FF non-drop timecode. Never truncates a numeric prefix.
/// Frame count uses nominal rounded-up rate; frame duration uses exact rate.
pub fn parse_duration(input: &str, fps: f64) -> Option<f64> {
    if !fps.is_finite() || !(1.0..=240.0).contains(&fps) {
        return None;
    }
    let s = input.trim();
    if !s.contains(':') {
        return finite(s);
    }
    let drop = if s.contains(';') {
        if s.bytes().filter(|b| *b == b';').count() != 1
            || s.matches(':').count() != 2
            || s.split_once(';')
                .is_some_and(|(_, tail)| tail.contains(':'))
        {
            return None;
        }
        Some(drop_frames(fps)?)
    } else {
        None
    };
    let parts: Vec<_> = s.split([':', ';']).collect();
    if parts.len() != 4
        || parts
            .iter()
            .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let n: Vec<u32> = parts
        .iter()
        .map(|s| s.parse::<u32>())
        .collect::<Result<_, _>>()
        .ok()?;
    if n[1] >= 60 || n[2] >= 60 || f64::from(n[3]) >= fps.ceil() {
        return None;
    }
    // Timecode counts frames, including at 30000/1001. N3: preserve source time.
    let nominal_frames = (f64::from(n[0]) * 3600.0 + f64::from(n[1]) * 60.0 + f64::from(n[2]))
        * fps.ceil()
        + f64::from(n[3]);
    let skipped = if let Some(drop) = drop {
        // SMPTE drop-frame skips labels at each minute except multiples of ten.
        if !n[1].is_multiple_of(10) && n[2] == 0 && n[3] < drop {
            return None;
        }
        let minutes = u64::from(n[0]) * 60 + u64::from(n[1]);
        (minutes - minutes / 10) * u64::from(drop)
    } else {
        0
    };
    Some((nominal_frames - skipped as f64) / fps)
}

fn drop_frames(fps: f64) -> Option<u32> {
    if (fps - 29.97).abs() < 0.0001 || (fps - 30000. / 1001.).abs() < 0.0001 {
        Some(2)
    } else if (fps - 59.94).abs() < 0.0001 || (fps - 60000. / 1001.).abs() < 0.0001 {
        Some(4)
    } else {
        None
    }
}
impl NewProjectForm {
    pub fn buttons(&self) -> (&'static str, bool, bool) {
        (
            if self.submitting {
                "Creating…"
            } else {
                "Create"
            },
            self.can_create(),
            !self.submitting,
        )
    }
    pub fn link_presentation(&self) -> (&'static str, &'static str, &'static str) {
        if self.linked == Some(true) {
            ("link", LINK_AX, "Unlock Aspect Ratio")
        } else {
            // SF Symbols has no `link.slash`: an unlocked link is the same
            // chain, drawn faint (`show_link`).
            ("link", LINK_AX, "Lock Aspect Ratio")
        }
    }
    /// Native width/height notifications call this for the edited dimension.
    pub fn edit_dimension(&mut self, width: bool, draft: String) -> Result<(), Failure> {
        if self.submitting {
            return Err(Failure::Busy);
        }
        let ratio = finite(&self.width)
            .zip(finite(&self.height))
            .filter(|(w, h)| *w > 0. && *h > 0.);
        if self.linked == Some(true)
            && let Some(((w, h), value)) = ratio.zip(finite(&draft))
        {
            if width {
                self.height = (value * h / w).round().to_string();
            } else {
                self.width = (value * w / h).round().to_string();
            }
        }
        if width {
            self.width = draft;
        } else {
            self.height = draft;
        }
        self.preset = None;
        Ok(())
    }
}
pub fn unique(base: &str, names: &[String]) -> String {
    let names: std::collections::BTreeSet<_> = names.iter().map(String::as_str).collect();
    if !names.contains(base) {
        return base.into();
    }
    for suffix in 2_u64.. {
        let name = format!("{base} {suffix}");
        if !names.contains(name.as_str()) {
            return name;
        }
    }
    unreachable!("finite library cannot contain every u64 suffix")
}
