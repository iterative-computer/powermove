//! What a client's video is: one every browser plays, 1080p or, where the
//! composition has more, up to 4K, and what stands in its way.
use pm_builtins::delivery::Plan;
use pm_cloud_client::wire::reviews::{Film, Range, Rate};
use pm_kernel::Published;
use pm_promedia::export_panel::{Options, Scale};
use pm_protocol::color::ColorMode;

/// The wire's `REVIEW_LIMITS`.
const SIDE: std::ops::RangeInclusive<u32> = 16..=4096;
const BYTES: u64 = 20 << 30;
const SECONDS: f64 = 4. * 3600.;
/// A page plays no more frames in a second.
const FPS: f64 = 60.;
const SOUND_KBPS: u32 = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Size {
    Hd,
    /// As the composition is, up to 4K.
    Most,
}
impl Size {
    pub fn from(id: &str) -> Self {
        if id == "most" { Self::Most } else { Self::Hd }
    }
}
/// The composition that is open: its size, its frames in a second, its length
/// and its work area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Comp {
    pub size: (f64, f64),
    pub fps: f64,
    pub seconds: f64,
    pub work: Option<(f64, f64)>,
    pub hdr: bool,
}
impl Comp {
    pub fn of(open: &Published) -> Option<Self> {
        let root = open.snapshot.root()?;
        let comp = pm_kernel::model::comp_node(root, open.snapshot.open_comp().as_deref())?;
        let number = |key: &str| comp.get(key).and_then(crate::node_number);
        let seconds = number("dur")?;
        let work = comp.get("work").and_then(|work| {
            let work = work.to_value();
            match work.as_array()?.as_slice() {
                [from, to] => Some((from.as_f64()?, to.as_f64()?)),
                _ => None,
            }
        });
        Some(Self {
            size: (number("w")?, number("h")?),
            fps: number("fps")?,
            seconds,
            // One as long as the composition was never set.
            work: work.filter(|(from, to)| to > from && (*from > 1e-6 || *to < seconds - 1e-6)),
            hdr: pm_render::composite::project_color(root).is_ok_and(|color| color.mode == ColorMode::Hdr),
        })
    }
    /// Never larger than it is, and with even sides.
    pub fn sized(&self, size: Size) -> (u32, u32) {
        let (long, short) = match size {
            Size::Hd => (1920., 1080.),
            Size::Most => (3840., 2160.),
        };
        let (w, h) = self.size;
        let scale = (long / w.max(h)).min(short / w.min(h)).min(1.);
        let even = |side: f64| (side * scale / 2. + 1e-6) as u32 * 2;
        (even(w), even(h))
    }
    /// What there is to choose from: 1080p, and what more it has.
    pub fn most(&self) -> Option<String> {
        let ((w, h), (hd, _)) = (self.sized(Size::Most), self.sized(Size::Hd));
        let (long, short) = (w.max(h), w.min(h));
        (f64::from(w) > f64::from(hd) * 1.05).then(|| if long == 3840 { "4K".into() } else { format!("{short}p") })
    }
    fn rate(&self) -> f64 {
        self.fps / (self.fps / FPS - 1e-3).ceil().max(1.)
    }
    fn length(&self, all: bool) -> f64 {
        self.work.filter(|_| !all).map_or(self.seconds, |(from, to)| to - from)
    }
    /// Why no page could take it.
    pub fn problem(&self, size: Size, all: bool) -> Option<(&'static str, &'static str)> {
        let (w, h) = self.sized(size);
        if !SIDE.contains(&w.min(h)) {
            return Some(("This composition is too narrow for a video.", "Send one with sides closer to each other."));
        }
        if self.length(all) > SECONDS {
            return Some(("It’s longer than four hours.", "Set a work area and send that part."));
        }
        let bytes = self.length(all) * f64::from(kbps((w, h), self.rate()) + SOUND_KBPS) * 125.;
        (bytes > BYTES as f64).then_some(("The video would be larger than 20 GB.", "Send a shorter part, or send 1080p."))
    }
    pub fn options(&self, size: Size, all: bool) -> Options {
        let (width, height) = self.sized(size);
        let mut options = Options::new(width, height, self.rate());
        options.scale = Scale::Custom("custom".into());
        options.range = if all || self.work.is_none() { "all" } else { "work" }.into();
        options
    }
}
/// The picture's data rate: what grain and slow gradients need at this size
/// with a keyframe every second.
fn kbps((w, h): (u32, u32), fps: f64) -> u32 {
    let size = f64::from(w) * f64::from(h) / (1920. * 1080.);
    let rate = (fps / 30.).max(0.8);
    (16_000. * size.powf(0.75) * rate.powf(0.6)).round().max(2_000.) as u32
}
/// Has `plan` make a file for a page, and says its measures.
pub fn for_page(plan: &mut Plan) -> Result<(Film, Range), String> {
    let settings = plan.settings.as_mut().ok_or("Nothing to send")?;
    let rate = Rate { num: settings.frame_rate.num, den: settings.frame_rate.den };
    let (width, height) = (settings.size.width, settings.size.height);
    settings.delivery.web = true;
    settings.delivery.bitrate_kbps = Some(kbps((width, height), f64::from(rate.num) / f64::from(rate.den)));
    let frames = u32::try_from(plan.frames).map_err(|_| "It’s too long to send.")?;
    let range = Range { start: settings.range.start.get(), end: settings.range.end.get() };
    Ok((Film { width, height, frame_rate: rate, frames, audio: settings.audio }, range))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn comp(w: f64, h: f64, fps: f64) -> Comp {
        Comp { size: (w, h), fps, seconds: 60., work: None, hdr: false }
    }
    #[test]
    fn it_is_as_large_as_the_composition_and_no_larger_than_a_page_takes() {
        let sizes = |w, h| (comp(w, h, 25.).sized(Size::Hd), comp(w, h, 25.).sized(Size::Most), comp(w, h, 25.).most());
        assert_eq!(sizes(1920., 1080.), ((1920, 1080), (1920, 1080), None));
        assert_eq!(sizes(1280., 720.), ((1280, 720), (1280, 720), None), "never enlarged");
        assert_eq!(sizes(3840., 2160.), ((1920, 1080), (3840, 2160), Some("4K".into())));
        assert_eq!(sizes(2160., 3840.), ((1080, 1920), (2160, 3840), Some("4K".into())));
        assert_eq!(sizes(2560., 1440.), ((1920, 1080), (2560, 1440), Some("1440p".into())));
        assert_eq!(sizes(1080., 1080.), ((1080, 1080), (1080, 1080), None));
        assert_eq!(sizes(1921., 1081.), ((1918, 1080), (1920, 1080), None), "even sides");
        assert_eq!(sizes(4096., 1716.), ((1920, 804), (3840, 1608), Some("4K".into())));
    }
    #[test]
    fn a_page_never_gets_more_than_sixty_frames_a_second() {
        let rate = |fps| comp(1920., 1080., fps).rate();
        assert_eq!((rate(24.), rate(60.), rate(120.), rate(100.)), (24., 60., 60., 50.));
        assert!((rate(59.94) - 59.94).abs() < 1e-9);
        assert!((rate(119.88) - 59.94).abs() < 1e-9);
    }
    #[test]
    fn what_no_page_takes_is_said_before_anything_is_drawn() {
        let fine = comp(1920., 1080., 25.);
        assert_eq!(fine.problem(Size::Hd, true), None);
        assert!(comp(8000., 20., 25.).problem(Size::Hd, true).unwrap().0.contains("narrow"));
        let long = Comp { seconds: 15_000., work: Some((0., 60.)), ..fine };
        assert!(long.problem(Size::Hd, true).unwrap().0.contains("four hours"));
        assert_eq!(long.problem(Size::Hd, false), None, "the work area is short enough");
        let heavy = Comp { seconds: 10_000., size: (3840., 2160.), ..fine };
        assert!(heavy.problem(Size::Most, true).unwrap().0.contains("20 GB"));
        assert_eq!(Comp { seconds: 7_000., ..heavy }.problem(Size::Hd, true), None);
    }
}
