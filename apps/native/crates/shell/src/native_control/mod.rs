//! One control per kind, for the chrome, sheets, Settings, popovers and panel
//! headers: what a control is told and what it says back are the same
//! everywhere. On the Mac AppKit draws them (`mac`); elsewhere we do (`drawn`).
//! `crate::kit` holds the recipes the drawn ones are made of.
use crate::native::SEGMENT_MENU_INDICATOR;
use gpui::*;
use serde_json::Value;
use std::rc::Rc;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub use drawn::*;

#[derive(Clone, Copy, PartialEq)]
enum SliderStep {
    Moved,
    Ended,
    Cancelled,
}

/// A pull along the track, in the control's own range (`Range::position`):
/// the target translates it into the panel's value.
struct SliderDrag {
    start: f64,
    min: f64,
    max: f64,
    anchor: f64,
    points_to_value: f64,
    cancelled: bool,
}

impl SliderDrag {
    fn sample(&self, x: f64) -> Option<f64> {
        (!self.cancelled).then(|| {
            (self.start + (x - self.anchor) * self.points_to_value).clamp(self.min, self.max)
        })
    }

    fn cancel(&mut self) -> f64 {
        self.cancelled = true;
        self.start
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn slider_right_click_restores_the_start_and_suppresses_release() {
    let mut drag = SliderDrag {
        start: 0.25,
        min: 0.,
        max: 1.,
        anchor: 25.,
        points_to_value: 1. / 100.,
        cancelled: false,
    };
    assert_eq!(drag.sample(75.), Some(0.75));
    assert_eq!(drag.cancel(), 0.25);
    assert_eq!(drag.sample(200.), None);
    assert_eq!(drag.sample(50.), None, "a release sends no change");
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn a_pull_covers_the_controls_own_range() {
    let drag = SliderDrag {
        start: 100.,
        min: 0.,
        max: 100.,
        anchor: 72.,
        points_to_value: 100. / 65.,
        cancelled: false,
    };
    assert_eq!(drag.sample(72.), Some(100.));
    assert_eq!(drag.sample(39.5).map(f64::round), Some(50.));
    assert_eq!(drag.sample(-400.), Some(0.));
    assert_eq!(drag.sample(400.), Some(100.));
}

#[derive(Clone, Copy)]
pub enum Kind {
    Popup,
    /// A kit pop-up bezel whose searchable menu is supplied by its panel.
    PopupTrigger,
    Checkbox,
    /// One radio button; its group is the caller's.
    Radio,
    Switch,
    Push,
    /// `options` are the segments (`"label"` or `"symbol"` with a `"label"`
    /// for accessibility); the value is the selected index.
    Segmented,
    /// A slider. Its one option is its range (`{"min","max","step","log"}`);
    /// without one the value is 0–1.
    Slider,
    /// The system search field: `label` is its placeholder, the value its
    /// text, sent as it is typed. Return, Escape and Down hand the keyboard
    /// back to the window's content and are sent as `{"key": …}` (`Enter`,
    /// `Escape`, `ArrowDown`) for the view to act on.
    Search,
    /// A plain one-line field: `label` is its placeholder, the value its
    /// text, sent as it is typed. `symbol` is its content type, the hint
    /// AutoFill reads: `email`, or `code` for a one-time code (digits
    /// only, six at most: a pasted "123 456" arrives as "123456"). Return,
    /// Escape and Tab are sent as `{"key": …}` (`Enter`, `Escape`, `Tab`);
    /// the keyboard stays in the field.
    Text,
    /// AppKit's colour well in its minimal style (a swatch with a chevron
    /// that opens the system's colours): the value is `#rrggbb`.
    Well,
}

/// A slider's value range. A logarithmic one moves its track in ln(value),
/// so each equal pull multiplies the value (brightness, size).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub log: bool,
}

impl Range {
    /// From the slider's single option (`{"min","max","step","log"}`).
    pub fn of(options: &[Value]) -> Self {
        let o = options.first().cloned().unwrap_or(Value::Null);
        let n = |k: &str, d: f64| o[k].as_f64().filter(|v| v.is_finite()).unwrap_or(d);
        let (min, max) = (n("min", 0.), n("max", 1.));
        let log = o["log"] == true && min > 0. && max > min;
        Self {
            min,
            max: max.max(min),
            step: n("step", 0.).max(0.),
            log,
        }
    }
    fn position(self, value: f64) -> f64 {
        let v = value.clamp(self.min, self.max);
        if self.log { v.ln() } else { v }
    }
    fn value(self, position: f64) -> f64 {
        let v = if self.log { position.exp() } else { position };
        let v = if self.step > 0. {
            (v / self.step).round() * self.step
        } else {
            // Three significant digits: a pull lands on a value one can read.
            let digits = 2 - v.abs().max(1e-9).log10().floor() as i32;
            let scale = 10f64.powi(digits.max(0));
            (v * scale).round() / scale
        };
        v.clamp(self.min, self.max)
    }
    /// One arrow-key step: the declared step, else 1/20 of the track.
    fn nudge(self, value: f64, up: bool) -> f64 {
        let sign = if up { 1. } else { -1. };
        if self.log {
            let span = (self.max.ln() - self.min.ln()) / 20.;
            return self
                .value((self.position(value) + sign * span).clamp(self.min.ln(), self.max.ln()));
        }
        let step = if self.step > 0. {
            self.step
        } else {
            (self.max - self.min) / 20.
        };
        self.value((value + sign * step).clamp(self.min, self.max))
    }
}

/// The value VoiceOver reads: up to three significant digits, trailing
/// zeros trimmed.
fn readable(v: f64) -> String {
    let digits = (2 - v.abs().max(1e-9).log10().floor() as i32).clamp(0, 6) as usize;
    let text = format!("{v:.digits$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

/// A glass search's height, and where its parts stand: the magnifier and the
/// shortcut hint one inset from the capsule's ends, the text after a gap.
pub const HEADER_SEARCH_HEIGHT: f32 = 32.;

#[derive(Clone, Copy, PartialEq)]
pub struct BuildSnapshot {
    pub revision: Option<u64>,
    pub ready: Option<f32>,
    /// A row filters its label and snapshot together; standalone controls filter here.
    pub filter: Option<Filter>,
}

/// Shared boundary for live GPUI content and build snapshots.
/// Row-owned filters remain on the ancestor when `filter` is None.
pub(crate) fn reveal_paint(build: Option<BuildSnapshot>) -> (Vec<Filter>, f32) {
    let filters = build
        .and_then(|b| b.filter)
        .filter(|f| !f.is_identity())
        .into_iter()
        .collect();
    let alpha = if build.is_some_and(|b| b.revision.is_none() && b.ready.is_none()) {
        0.
    } else {
        1.
    };
    (filters, alpha)
}

pub struct ControlSpec<'a> {
    pub kind: Kind,
    pub label: &'a str,
    pub identifier: &'a str,
    pub value: &'a Value,
    pub options: Vec<Value>,
    pub disabled: bool,
    pub default: bool,
    pub destructive: bool,
    /// A borderless pop-up sized to its title, for panel bars (the viewer's
    /// zoom and resolution); rows and sheets keep the bezel at `value_column`.
    pub inline: bool,
    /// An inline pop-up titled in the secondary ink: an option under the
    /// content it qualifies (a composer's option bar, a list's sort). A bar
    /// of controls keeps the primary ink, so its titles never read disabled.
    pub quiet: bool,
    /// A pull-down (the menu drops below a title that names the value, as
    /// the Project header's picker): its first item is the title.
    pub pull: bool,
    /// The view's one accent action: a push button tinted with this colour.
    pub tint: Option<u32>,
    /// A push button's leading SF Symbol. On a search field, its shortcut
    /// (`⌘F`): the field is then the view's one prominent search, drawn large
    /// with the shortcut at its trailing end while it is empty.
    pub symbol: Option<&'a str>,
    /// A push button with the system's liquid glass bezel at the large size
    /// (macOS 26 and later; the plain bezel before): a surface's one raised
    /// action. A segmented control in the system's capsule at the large
    /// size: a header's one mode switch.
    pub glass: bool,
    /// In a row's value column: as high as a value well. A pop-up has no
    /// bezel there and fills the well its row draws under it, so it is the
    /// same well as the fields beside it; a segmented control is the small
    /// size.
    pub well: bool,
}

/// The value a row stands for (a plain string row is its own value).
fn row_value(option: &Value) -> &Value {
    option.get("v").unwrap_or(option)
}

/// Lists a pop-up's rows when its menu opens.
pub type RowSource = Rc<dyn Fn() -> Vec<Value>>;

/// Whether a press at `x` opens a tool's menu of variants, not the tool.
pub(crate) fn opens_variant_menu(
    x: f64,
    width: f64,
    selected: bool,
    indicator: bool,
    secondary: bool,
) -> bool {
    // The toolbar's chevron sits inside the trailing padding. The
    // padding outside the chevron is still part of the tool button.
    const INDICATOR_INSET: f64 = 14.;
    let center = width - INDICATOR_INSET;
    let on_indicator = indicator && (x - center).abs() <= SEGMENT_MENU_INDICATOR / 2.;
    (0. ..width).contains(&x) && (secondary || selected || on_indicator)
}

#[cfg(test)]
mod variant_click_tests {
    use super::opens_variant_menu;

    const WIDTH: f64 = 51.;
    const POINTS: [f64; 5] = [0.5, 16., 27., 37., 50.5];

    #[test]
    fn inactive_primary_only_opens_the_chevron() {
        assert_eq!(
            POINTS.map(|x| opens_variant_menu(x, WIDTH, false, true, false)),
            [false, false, false, true, false],
        );
    }

    #[test]
    fn active_primary_opens_the_menu_across_the_whole_segment() {
        assert!(
            POINTS
                .into_iter()
                .all(|x| opens_variant_menu(x, WIDTH, true, true, false))
        );
    }

    #[test]
    fn secondary_opens_the_menu_across_the_whole_segment_in_both_states() {
        for selected in [false, true] {
            assert!(
                POINTS
                    .into_iter()
                    .all(|x| opens_variant_menu(x, WIDTH, selected, true, true))
            );
        }
    }

    #[test]
    fn the_menu_hit_area_stops_at_the_adjacent_segment() {
        assert!(!opens_variant_menu(37., WIDTH, false, false, false));
        assert!(!opens_variant_menu(WIDTH, WIDTH, true, true, true));
        assert!(!opens_variant_menu(-1., WIDTH, true, true, true));
    }
}

impl NativeControl {
    /// A native search with the same height as the kit's header buttons.
    pub fn header_search(
        label: &str,
        id: &str,
        value: &str,
        t: &pm_design::Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        #[cfg(target_os = "macos")]
        let shortcut = "⌘F";
        #[cfg(not(target_os = "macos"))]
        let shortcut = "Ctrl+F";
        Self::header_search_with_shortcut(label, id, value, shortcut, t, window, cx)
    }

    /// The search field in a sidebar whose focus shortcut differs from Find.
    pub fn header_search_with_shortcut(
        label: &str,
        id: &str,
        value: &str,
        shortcut: &str,
        t: &pm_design::Tokens,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut control = Self::new(
            ControlSpec {
                kind: Kind::Search,
                label,
                identifier: id,
                value: &Value::String(value.to_owned()),
                options: vec![],
                disabled: false,
                default: false,
                destructive: false,
                inline: false,
                quiet: false,
                pull: false,
                tint: None,
                symbol: None,
                glass: true,
                well: false,
            },
            t,
            window,
            cx,
        );
        Self::style_header_search(&mut control, value, shortcut, t);
        control
    }
}
