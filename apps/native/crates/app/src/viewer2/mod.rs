//! Viewer 2: output mastering switch (SDR / PQ / HLG), engine-drawn locked
//! overlays (safe areas, guides), a popout viewer window and the View-menu
//! items for them. Everything here is main-thread AppKit glue; pixels,
//! overlays and output transforms are drawn by engine-service in its final
//! display pass, never by GPUI.
use crate::session::Controller;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(not(target_os = "macos"))]
mod drawn;
#[cfg(not(target_os = "macos"))]
pub use drawn::*;
use gpui::Context;
use pm_engine_service::{Channels, MediaMode, OverlayGeometry, OverlayLine, color::Mastering};

/// The viewer's output transform. SDR keeps the default extended-linear P3
/// layer (EDR values preserved); PQ and HLG relabel the layer BT.2100 and
/// apply the engine's explicit mastering transform.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OutputMode {
    #[default]
    Sdr,
    /// An HDR project's light in the EDR layer, up to the display's headroom.
    Edr,
    Pq,
    Hlg,
}
/// Explicit mastering peaks (nits) of an SDR project; an HDR project's come
/// from the project. Dynamic display headroom never edits authored light; it
/// is telemetry for WindowServer's display mapping.
pub const SOURCE_PEAK: f32 = 1000.;
pub const TARGET_PEAK: f32 = 1000.;
impl OutputMode {
    pub const ALL: [OutputMode; 4] = [
        OutputMode::Sdr,
        OutputMode::Edr,
        OutputMode::Pq,
        OutputMode::Hlg,
    ];
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "sdr" | "linear" | "p3" => Some(Self::Sdr),
            "edr" => Some(Self::Edr),
            "pq" | "hdr10" | "st2084" => Some(Self::Pq),
            "hlg" => Some(Self::Hlg),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Sdr => "sdr",
            Self::Edr => "edr",
            Self::Pq => "pq",
            Self::Hlg => "hlg",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Sdr => "SDR (Extended Linear P3)",
            Self::Edr => "HDR EDR (Extended Linear P3)",
            Self::Pq => "HDR PQ (BT.2100)",
            Self::Hlg => "HDR HLG (BT.2100)",
        }
    }
    pub fn mastering(self) -> Mastering {
        match self {
            Self::Sdr => Mastering::LinearP3,
            Self::Edr => Mastering::Edr,
            Self::Pq => Mastering::Pq {
                source_peak: SOURCE_PEAK,
                target_peak: TARGET_PEAK,
            },
            Self::Hlg => Mastering::Hlg {
                source_peak: SOURCE_PEAK,
                target_peak: TARGET_PEAK,
            },
        }
    }
}

/// SMPTE ST 2046-1 safe areas: action safe 93 %, title safe 90 % of each axis.
pub const ACTION_SAFE: f32 = 0.93;
pub const TITLE_SAFE: f32 = 0.90;
/// Linear P3 RGBA. Neutral grey safe areas, accent-blue guides; both partly
/// transparent so the picture stays readable under them.
const SAFE_COLOR: [f32; 4] = [0.75, 0.75, 0.75, 0.7];
/// How long the outline waits for its picture at most: past it, the
/// picture is not coming in sync (a failed frame, a hidden viewer).
const GIZMO_WAIT_AT_MOST: std::time::Duration = std::time::Duration::from_secs(1);
const GUIDE_COLOR: [f32; 4] = [0.05, 0.35, 1.0, 0.7];

/// A look's guide paint (sRGB) as the engine's linear P3, at the stock
/// alpha so the picture reads through; `stock` when the look sets none.
fn guide_paint(paint: Option<u32>, stock: [f32; 4]) -> [f32; 4] {
    let Some(rgb) = paint else { return stock };
    let linear = |s: u32| {
        let v = ((rgb >> s) & 255) as f32 / 255.;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let (r, g, b) = (linear(16), linear(8), linear(0));
    [
        0.822_462 * r + 0.177_538 * g,
        0.033_194 * r + 0.966_806 * g,
        0.017_083 * r + 0.072_397 * g + 0.910_520 * b,
        stock[3],
    ]
}
fn rect(lines: &mut Vec<OverlayLine>, scale: f32, color: [f32; 4]) {
    let (a, b) = ((1. - scale) / 2., (1. + scale) / 2.);
    for ends in [[a, a, b, a], [b, a, b, b], [b, b, a, b], [a, b, a, a]] {
        lines.push(OverlayLine { ends, color });
    }
}
/// Normalized to the content viewport, so they register with the picture at
/// any zoom, size or display (the engine draws them in the same pass). The
/// viewer scope's `materials.guides` colours them, in both viewers.
pub fn overlay_lines(
    safe: bool,
    guides: bool,
    look: &pm_design::look::materials::Guides,
) -> Vec<OverlayLine> {
    let mut lines = vec![];
    let safe_color = guide_paint(look.safe, SAFE_COLOR);
    let guide_color = guide_paint(look.color, GUIDE_COLOR);
    if safe {
        rect(&mut lines, ACTION_SAFE, safe_color);
        rect(&mut lines, TITLE_SAFE, safe_color);
    }
    if guides {
        for third in [1. / 3., 2. / 3.] {
            lines.push(OverlayLine {
                ends: [third, 0., third, 1.],
                color: guide_color,
            });
            lines.push(OverlayLine {
                ends: [0., third, 1., third],
                color: guide_color,
            });
        }
        // Centre cross, 4 % of each axis.
        lines.push(OverlayLine {
            ends: [0.48, 0.5, 0.52, 0.5],
            color: guide_color,
        });
        lines.push(OverlayLine {
            ends: [0.5, 0.48, 0.5, 0.52],
            color: guide_color,
        });
    }
    lines
}
/// The Resolution pop-up (Preview Resolution), read from the same view state
/// the panel writes. The engine renders at it; `Auto` adapts while playing.
pub fn engine_quality(chosen: pm_panel_viewerchrome::state::Quality) -> pm_engine_service::Quality {
    use pm_engine_service::Quality as Q;
    use pm_panel_viewerchrome::state::Quality as Chosen;
    match chosen {
        Chosen::Auto => Q::Auto,
        Chosen::Full => Q::Full,
        Chosen::Half => Q::Half,
        Chosen::Quarter => Q::Quarter,
    }
}

/// Menu tags. Stable: automation names the same actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Output(OutputMode),
    /// View › Channels: what the viewer shows of the picture.
    Channels(Channels),
    Rulers,
    Grid,
    ClearGuides,
    LockGuides,
    Snapping,
    SafeAreas,
    Guides,
    Popout,
    Media(MediaMode),
    ToggleProxies,
    ApplyLut,
    /// An index of [`crate::colour::CAMERA_LOGS`], or the file's own reading.
    Interpret(Option<usize>),
    /// The Interpret Footage sheet: every member of the clip's colour reading.
    InterpretFootage,
    CleanAperture,
    RenderSelection,
    KeepRendered,
    DeleteRendered,
    Skimming,
    AudioSkimming,
    /// The comment pins over the viewer.
    Comments,
}
/// View › Channels, in the order of the menu, with their palette commands
/// and After Effects' keys (⌥1 to ⌥4; the overlay ⌥5).
pub const CHANNELS: [(Channels, &str, &str); 7] = [
    (Channels::Rgb, "RGB", "viewer.showRGB"),
    (Channels::Red, "Red", "viewer.showRed"),
    (Channels::Green, "Green", "viewer.showGreen"),
    (Channels::Blue, "Blue", "viewer.showBlue"),
    (Channels::Alpha, "Alpha", "viewer.showAlpha"),
    (
        Channels::AlphaOverlay,
        "Alpha Overlay",
        "viewer.showAlphaOverlay",
    ),
    (
        Channels::RangeOverlay,
        "Over-Range and Out-of-Gamut",
        "viewer.showRangeOverlay",
    ),
];
/// View › Viewer Media, in the order of the menu.
const MEDIA_MODES: [(MediaMode, &str); 4] = [
    (MediaMode::Automatic, "Automatic"),
    (MediaMode::Originals, "Originals"),
    (MediaMode::ProxyPreferred, "Proxy Preferred"),
    (MediaMode::ProxyOnly, "Proxy Only"),
];
impl Action {
    /// Every action the View menu can hold; an item's tag is its place here.
    /// New actions go at the end, so earlier tags stay as they are.
    const ALL: [Action; 41] = [
        Action::Output(OutputMode::Sdr),
        Action::Output(OutputMode::Pq),
        Action::Output(OutputMode::Hlg),
        Action::SafeAreas,
        Action::Guides,
        Action::Popout,
        Action::Media(MediaMode::Automatic),
        Action::Media(MediaMode::Originals),
        Action::Media(MediaMode::ProxyPreferred),
        Action::Media(MediaMode::ProxyOnly),
        Action::ToggleProxies,
        Action::Output(OutputMode::Edr),
        Action::ApplyLut,
        Action::Interpret(None),
        Action::Interpret(Some(0)),
        Action::Interpret(Some(1)),
        Action::Interpret(Some(2)),
        Action::Interpret(Some(3)),
        Action::Interpret(Some(4)),
        Action::Interpret(Some(5)),
        Action::CleanAperture,
        Action::RenderSelection,
        Action::KeepRendered,
        Action::DeleteRendered,
        Action::Skimming,
        Action::AudioSkimming,
        Action::InterpretFootage,
        Action::Channels(Channels::Rgb),
        Action::Channels(Channels::Red),
        Action::Channels(Channels::Green),
        Action::Channels(Channels::Blue),
        Action::Channels(Channels::Alpha),
        Action::Channels(Channels::AlphaOverlay),
        Action::Channels(Channels::RangeOverlay),
        Action::Rulers,
        Action::Grid,
        Action::ClearGuides,
        Action::LockGuides,
        Action::Snapping,
        Action::Interpret(Some(6)),
        Action::Comments,
    ];
    fn tag(self) -> isize {
        Self::ALL.iter().position(|a| *a == self).unwrap() as isize
    }
    fn from_tag(tag: isize) -> Option<Self> {
        usize::try_from(tag)
            .ok()
            .and_then(|i| Self::ALL.get(i).copied())
    }
}

/// Pointer input on an embedded pane (Studio 3D views).
#[derive(Clone, Copy, Debug)]
pub enum PaneInput {
    Down([f64; 2]),
    Drag([f64; 2]),
    Up([f64; 2]),
    Scroll(f64),
}
/// Development builds: a View-menu render action by its menu title, for
/// on-screen reviews that must not press a menu item.
#[cfg(debug_assertions)]
pub fn review_action(title: &str) -> Option<Action> {
    match title {
        "Render Selection" => Some(Action::RenderSelection),
        "Keep Rendered" => Some(Action::KeepRendered),
        "Delete Rendered Frames" => Some(Action::DeleteRendered),
        _ => None,
    }
}

/// The viewer action a palette or keyboard command names.
pub fn command_action(command: &str) -> Option<Action> {
    if let Some((mode, _, _)) = CHANNELS.iter().find(|(_, _, c)| *c == command) {
        return Some(Action::Channels(*mode));
    }
    Some(match command {
        "viewer.safeAreas" => Action::SafeAreas,
        "viewer.rulers" => Action::Rulers,
        "viewer.grid" => Action::Grid,
        "viewer.clearGuides" => Action::ClearGuides,
        "viewer.lockGuides" => Action::LockGuides,
        "viewer.snapping" => Action::Snapping,
        "viewer.guides" => Action::Guides,
        "viewer.comments" => Action::Comments,
        "viewer.popout" => Action::Popout,
        "viewer.toggleProxies" => Action::ToggleProxies,
        "viewer.renderSelection" => Action::RenderSelection,
        "viewer.keepRendered" => Action::KeepRendered,
        "viewer.deleteRendered" => Action::DeleteRendered,
        "viewer.applyLut" => Action::ApplyLut,
        "viewer.media.automatic" => Action::Media(MediaMode::Automatic),
        "viewer.media.originals" => Action::Media(MediaMode::Originals),
        "viewer.media.preferred" => Action::Media(MediaMode::ProxyPreferred),
        "viewer.media.proxy" => Action::Media(MediaMode::ProxyOnly),
        "viewer.interpretFootage" => Action::InterpretFootage,
        "viewer.interpret" => Action::Interpret(None),
        _ => {
            // `viewer.interpret.0` and on, in the order of `colour::CAMERA_LOGS`.
            let log = command.strip_prefix("viewer.interpret.")?.parse().ok()?;
            crate::colour::CAMERA_LOGS.get(log)?;
            Action::Interpret(Some(log))
        }
    })
}

impl Controller {
    /// The outline and handles: drawn by the app over the picture
    /// (`gizmo_layer`), on screen with the first picture of the revision
    /// they show (`gizmo_depicts`), never ahead of it.
    pub fn set_gizmos(
        &mut self,
        lines: Vec<OverlayLine>,
        at: Option<crate::gizmo_layer::Placement>,
    ) {
        #[cfg(target_os = "macos")]
        let Some((bare, parent, scale)) = self.gizmo_parent() else {
            return;
        };
        #[cfg(not(target_os = "macos"))]
        let (bare, parent, scale) = (self.bare_picture, self.playback_wake.as_ref(), 1.);
        // Of the playhead as it stands. The skimmer's picture is of another
        // time, and one the playhead has left never comes.
        let start = |seconds: f64| crate::session::frame_start_at(self.rate, seconds);
        let time = self.gizmo_time.filter(|_| self.skimming.at.is_none()).and_then(start).filter(|time| start(self.sought()) == Some(*time));
        self.gizmo_lock.attach(parent);
        self.gizmo_lock.draw(crate::gizmo_layer::Drawing {
            depicts: if at.is_some() {
                self.gizmo_depicts
            } else {
                crate::gizmo_layer::Depicts::Now
            },
            time,
            lines: if bare { Vec::new() } else { lines },
            marks: if bare { Vec::new() } else { self.gizmo_marks.clone() },
            at,
            scale,
            since: std::time::Instant::now(),
        });
    }
    /// The picture on screen finished: outlines waiting for it (or an
    /// earlier one) that its present didn't take show now; one waiting past
    /// `GIZMO_WAIT_AT_MOST` (a failed frame, a hidden viewer) shows anyway.
    pub fn settle_gizmos(&self, frame: Option<&pm_engine_service::FrameReport>) {
        if let Some(frame) = frame {
            self.gizmo_lock.retired(frame.stamp.revision, frame.time.get());
        }
        if self
            .gizmo_lock
            .waiting_since()
            .is_some_and(|since| since.elapsed() >= GIZMO_WAIT_AT_MOST)
        {
            self.gizmo_lock.flush();
        }
    }
    pub fn viewer_action(&mut self, action: Action, cx: &mut Context<Self>) {
        match action {
            Action::Output(mode) => self.set_output_mode(mode, cx),
            // Asking for the channel already shown goes back to the picture.
            Action::Channels(mode) => {
                self.channels = if self.channels == mode {
                    Channels::Rgb
                } else {
                    mode
                };
                self.apply_viewer_options();
                self.update_builtins(cx);
                cx.notify();
            }
            Action::Skimming => self.toggle_skimming(cx),
            Action::AudioSkimming => self.toggle_audio_skimming(cx),
            Action::Rulers | Action::Grid => {
                match action {
                    Action::Rulers => self.rulers = !self.rulers,
                    _ => self.grid = !self.grid,
                }
                let (rulers, grid) = (self.rulers, self.grid);
                if let Some(g) = self.builtins.gizmos.clone() {
                    g.update(cx, |g, cx| g.set_rulers(rulers, grid, cx));
                }
                // The composition fits inside the rulers at the next layout.
                self.apply_viewer_options();
                cx.notify();
            }
            Action::Snapping => {
                if let Some(g) = self.builtins.gizmos.clone() {
                    g.update(cx, |g, cx| g.toggle_snapping(cx));
                    self.apply_viewer_options();
                }
            }
            Action::LockGuides => {
                if let Some(g) = self.builtins.gizmos.clone() {
                    g.update(cx, |g, cx| g.toggle_guides_locked(cx));
                    self.apply_viewer_options();
                }
            }
            Action::ClearGuides => {
                if let Some(g) = self.builtins.gizmos.clone() {
                    g.update(cx, |g, cx| g.clear_guides(cx));
                }
            }
            Action::Comments => {
                let shown = !crate::comments::shown();
                pm_shell::set_viewer_preference(crate::comments::SHOWN, shown);
                for c in [self.builtins.comments.clone(), self.builtins.interface_comments.clone()].into_iter().flatten() {
                    c.update(cx, |c, cx| c.set_shown(shown, cx));
                }
                self.apply_viewer_options();
            }
            Action::SafeAreas => self.set_overlays(!self.safe_areas, self.guides, cx),
            Action::Guides => self.set_overlays(self.safe_areas, !self.guides, cx),
            Action::Popout => self.toggle_popout(cx),
            Action::Media(mode) => self.set_media_mode(mode, cx),
            // Premiere's toggle: proxies where they exist, or originals.
            Action::ToggleProxies => self.set_media_mode(
                if proxies_checked(self.media_mode) {
                    MediaMode::Originals
                } else {
                    MediaMode::ProxyPreferred
                },
                cx,
            ),
            Action::ApplyLut => self.apply_lut(cx),
            Action::Interpret(log) => {
                let log = log.map(|index| crate::colour::CAMERA_LOGS[index]);
                self.interpret_selection(log, cx);
            }
            Action::InterpretFootage => self.interpret_footage_sheet(cx),
            Action::CleanAperture => self.crop_selection(cx),
            Action::RenderSelection => self.render_selection(cx),
            Action::KeepRendered => self.keep_rendered(cx),
            Action::DeleteRendered => self.delete_rendered(cx),
        }
    }
    /// Re-applies output mode, media, Preview Resolution and overlays to
    /// every viewer of this editor (after any viewer is created or an option
    /// changes).
    pub fn apply_viewer_options(&mut self) {
        let popout = self.popout.as_ref().and_then(|p| p.viewer.borrow().clone());
        // Selection gizmos belong to the editing viewer alone.
        let geometries = [
            (self.viewer.as_ref(), self.overlay()),
            (popout.as_ref(), self.popout_overlay()),
        ];
        for (viewer, geometry) in geometries {
            let Some(viewer) = viewer else { continue };
            if let Err(e) = self
                .master(viewer)
                .and_then(|_| viewer.media_mode(self.media_mode))
                .and_then(|_| viewer.quality(self.quality))
                .and_then(|_| viewer.focus_group(self.focus_group.clone()))
                .and_then(|_| viewer.safe_areas(geometry))
            {
                self.message = format!("Viewer: {e}");
            }
        }
        self.options_applied();
    }
    pub fn toggle_popout(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.popout.take() {
            p.shutdown();
            self.apply_viewer_options();
            cx.notify();
            return;
        }
        let title = format!("{} — Viewer", self.window_title());
        match self.open_popout(&title, cx) {
            Ok((popout, closed)) => {
                self.popout = Some(popout);
                self.rebuild_popout_viewer();
                cx.spawn(async move |this, cx| {
                    if closed.recv().await.is_ok() {
                        let _ = this.update(cx, |v, cx| {
                            if let Some(p) = v.popout.take() {
                                p.shutdown();
                            }
                            v.apply_viewer_options();
                            cx.notify();
                        });
                    }
                })
                .detach();
            }
            Err(e) => self.message = format!("Popout viewer failed: {e}"),
        }
        self.apply_viewer_options();
        cx.notify();
    }
    pub fn set_media_mode(&mut self, mode: MediaMode, cx: &mut Context<Self>) {
        self.media_mode = mode;
        self.apply_viewer_options();
        self.publish_offline_media(cx);
        self.update_builtins(cx);
        let label = MEDIA_MODES
            .iter()
            .find(|(m, _)| *m == mode)
            .map_or("", |(_, l)| l);
        self.message = format!("Viewer media: {label}");
        cx.notify();
    }
    pub fn set_output_mode(&mut self, mode: OutputMode, cx: &mut Context<Self>) {
        self.output_mode = mode;
        self.apply_viewer_options();
        self.message = format!("Viewer output: {}", mode.label());
        cx.notify();
    }
    pub fn set_overlays(&mut self, safe: bool, guides: bool, cx: &mut Context<Self>) {
        self.safe_areas = safe;
        self.guides = guides;
        self.apply_viewer_options();
        cx.notify();
    }
    /// The picture of `seconds` waits for the timeline's next frame.
    pub(crate) fn hold_picture(&self, seconds: f64) {
        if let Some(start) = crate::session::frame_start_at(self.rate, seconds) {
            self.gizmo_lock.hold(start);
        }
    }
    /// Whether the picture on screen is the one of `seconds`.
    pub(crate) fn pictured(&self, seconds: f64) -> bool {
        self.viewer.is_none() || crate::session::frame_start_at(self.rate, seconds).is_none_or(|start| self.gizmo_lock.pictures(start))
    }
    /// Guides first; a huge selection loses its last boxes, never the guides.
    /// Lines that can't be drawn (a zero-size composition, a transform
    /// beyond a float) are left out, never unwrapped: this runs on the main
    /// thread for whatever the document holds.
    fn overlay(&self) -> OverlayGeometry {
        OverlayGeometry::lossy(overlay_lines(self.safe_areas, self.guides, &self.guide_look))
            .with_channels(self.channels)
    }
    fn popout_overlay(&self) -> OverlayGeometry {
        OverlayGeometry::lossy(overlay_lines(self.safe_areas, self.guides, &self.guide_look))
            .with_channels(self.channels)
    }
    /// A look changed the viewer's guides: both viewers draw them again.
    pub fn follow_guide_look(&mut self, t: &pm_design::Tokens) {
        let look = t.look.styles.materials.guides;
        if self.guide_look != look {
            self.guide_look = look;
            self.apply_viewer_options();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn output_modes_parse_and_map_to_valid_engine_mastering() {
        for mode in OutputMode::ALL {
            assert_eq!(OutputMode::parse(mode.name()), Some(mode));
            mode.mastering().params().unwrap();
        }
        assert_eq!(OutputMode::parse("HDR10"), Some(OutputMode::Pq));
        assert_eq!(OutputMode::parse("rec709"), None);
        assert_eq!(OutputMode::Sdr.mastering(), Mastering::LinearP3);
        assert_eq!(OutputMode::Pq.mastering().params().unwrap()[0], 1.);
        assert_eq!(OutputMode::Hlg.mastering().params().unwrap()[0], 2.);
    }
    /// Looks slice 5: the viewer scope's `materials.guides` colour the
    /// guides and safe areas (both viewers draw `overlay_lines`); stock
    /// keeps today's colours, and a look keeps the stock alpha.
    #[test]
    fn guide_colours_follow_the_viewer_look() {
        let stock = overlay_lines(true, true, &Default::default());
        assert!(stock[..8].iter().all(|l| l.color == SAFE_COLOR));
        assert!(stock[8..].iter().all(|l| l.color == GUIDE_COLOR));
        let t = pm_design::Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility::default())
            .with_recipes(std::sync::Arc::new(
                pm_design::look::Recipes::parse(&serde_json::json!({"scopes":{"viewer":{"materials":{"guides":{"color":"#ffffff","safe":"#ff0000"}}}}}))
                    .unwrap(),
            ));
        assert_eq!(t.panel("timeline").look.styles.materials.guides, Default::default());
        let look = t.panel("viewer").look.styles.materials.guides;
        let lines = overlay_lines(true, true, &look);
        let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4);
        assert!(lines[8..].iter().all(|l| near(l.color, [1., 1., 1., GUIDE_COLOR[3]])), "{:?}", lines[8].color);
        // sRGB red in linear P3: mostly red with a little green and blue.
        let red = lines[0].color;
        assert!(red[0] > 0.8 && red[1] < 0.05 && red[2] < 0.02 && red[3] == SAFE_COLOR[3], "{red:?}");
        assert_eq!(lines.iter().map(|l| l.ends).collect::<Vec<_>>(), stock.iter().map(|l| l.ends).collect::<Vec<_>>());
    }
    #[test]
    fn overlays_are_normalized_closed_rectangles_and_fit_the_engine_limit() {
        assert!(overlay_lines(false, false, &Default::default()).is_empty());
        let safe = overlay_lines(true, false, &Default::default());
        assert_eq!(safe.len(), 8);
        // Action safe inset 3.5 %, title safe 5 % on every edge.
        assert!((safe[0].ends[0] - 0.035).abs() < 1e-6);
        assert!((safe[4].ends[0] - 0.05).abs() < 1e-6);
        for rect in safe.chunks(4) {
            for i in 0..4 {
                let (end, next) = (&rect[i].ends[2..], &rect[(i + 1) % 4].ends[..2]);
                assert_eq!(end, next, "edges join into a closed rectangle");
            }
        }
        let all = overlay_lines(true, true, &Default::default());
        assert_eq!(all.len(), 8 + 4 + 2);
        assert!(all.len() <= OverlayGeometry::MAX_LINES);
        assert!(
            all.iter()
                .all(|l| l.ends.iter().all(|v| (0. ..=1.).contains(v)))
        );
        OverlayGeometry::new(all).unwrap();
    }
    #[test]
    fn menu_tags_round_trip() {
        for action in Action::ALL {
            assert_eq!(Action::from_tag(action.tag()), Some(action));
        }
        assert_eq!(Action::from_tag(-1), None);
        assert_eq!(Action::from_tag(99), None);
        // Every item View builds carries a tag (the guide toggles had none,
        // and building the menu panicked at launch).
        for (_, action) in GUIDE_TOGGLES {
            assert_eq!(Action::from_tag(action.tag()), Some(action));
        }
    }
    /// Building the View menu tags every item; an action missing from
    /// `Action::ALL` stopped the app at launch (Lock Guides and Snapping).
    #[test]
    fn every_menu_action_has_a_tag() {
        // Exhaustive: a new kind of action does not compile here until it is
        // listed, and then it must be in `ALL`.
        fn kinds(action: Action) -> Vec<Action> {
            match action {
                Action::Output(_) => OutputMode::ALL.map(Action::Output).to_vec(),
                Action::Channels(_) => CHANNELS.map(|(c, _, _)| Action::Channels(c)).to_vec(),
                Action::Media(_) => vec![
                    Action::Media(MediaMode::Automatic),
                    Action::Media(MediaMode::Originals),
                    Action::Media(MediaMode::ProxyPreferred),
                    Action::Media(MediaMode::ProxyOnly),
                ],
                Action::Interpret(_) => std::iter::once(None)
                    .chain((0..crate::colour::CAMERA_LOGS.len()).map(Some))
                    .map(Action::Interpret)
                    .collect(),
                Action::Rulers
                | Action::Grid
                | Action::ClearGuides
                | Action::LockGuides
                | Action::Snapping
                | Action::SafeAreas
                | Action::Guides
                | Action::Comments
                | Action::Popout
                | Action::ToggleProxies
                | Action::ApplyLut
                | Action::InterpretFootage
                | Action::CleanAperture
                | Action::RenderSelection
                | Action::KeepRendered
                | Action::DeleteRendered
                | Action::Skimming
                | Action::AudioSkimming => vec![action],
            }
        }
        let every = [
            Action::Output(OutputMode::Sdr),
            Action::Channels(Channels::Rgb),
            Action::Media(MediaMode::Automatic),
            Action::Interpret(None),
            Action::Rulers,
            Action::Grid,
            Action::ClearGuides,
            Action::LockGuides,
            Action::Snapping,
            Action::SafeAreas,
            Action::Guides,
            Action::Comments,
            Action::Popout,
            Action::ToggleProxies,
            Action::ApplyLut,
            Action::InterpretFootage,
            Action::CleanAperture,
            Action::RenderSelection,
            Action::KeepRendered,
            Action::DeleteRendered,
            Action::Skimming,
            Action::AudioSkimming,
        ];
        for action in every
            .into_iter()
            .flat_map(kinds)
            .chain(GUIDE_TOGGLES.map(|(_, a)| a))
        {
            assert!(Action::ALL.contains(&action), "{action:?} has no menu tag");
        }
    }
}

const GUIDE_TOGGLES: [(&str, Action); 2] = [
    ("Lock Guides", Action::LockGuides),
    ("Viewer Snapping", Action::Snapping),
];
fn guide_checked(action: Action, locked: bool, snapping: bool) -> bool {
    match action {
        Action::LockGuides => locked,
        Action::Snapping => snapping,
        _ => false,
    }
}
#[cfg(test)]
mod guide_menu_tests {
    use super::*;
    #[test]
    fn guide_toggles_follow_their_independent_states() {
        assert!(matches!(
            GUIDE_TOGGLES[0],
            ("Lock Guides", Action::LockGuides)
        ));
        assert!(matches!(
            GUIDE_TOGGLES[1],
            ("Viewer Snapping", Action::Snapping)
        ));
        for locked in [false, true] {
            for snapping in [false, true] {
                assert_eq!(guide_checked(GUIDE_TOGGLES[0].1, locked, snapping), locked);
                assert_eq!(
                    guide_checked(GUIDE_TOGGLES[1].1, locked, snapping),
                    snapping
                );
            }
        }
    }
}

fn proxies_checked(media: MediaMode) -> bool {
    matches!(media, MediaMode::ProxyPreferred | MediaMode::ProxyOnly)
}

#[cfg(test)]
#[test]
fn toggle_proxies_check_follows_viewer_media_mode() {
    for (mode, checked) in [
        (MediaMode::Automatic, false),
        (MediaMode::Originals, false),
        (MediaMode::ProxyPreferred, true),
        (MediaMode::ProxyOnly, true),
    ] {
        assert_eq!(proxies_checked(mode), checked, "{mode:?}");
    }
}
