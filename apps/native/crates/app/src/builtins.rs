//! Window-owned v4 runtime lifecycle and shell integration. The main thread
//! only publishes immutable trees and enqueues input; JavaScript runs on owners.
pub(crate) mod screens;
use crate::{review::flip, session::Controller, v4_view::SurfaceView};
use gpui::{prelude::*, *};
use pm_builtins::{BUILTIN_PANELS, Builtins, PlatformRequest, Publication};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    rc::Rc,
    sync::Arc,
};
pub(crate) type MediaProbeInputs = (
    crate::media_refresh::Inputs,
    BTreeMap<String, std::path::PathBuf>,
    BTreeMap<String, std::path::PathBuf>,
    u64,
);
/// At most one readiness read per host. New publications replace the
/// desired inputs in the controller; completion replans against the latest.
#[derive(Default)]
pub(crate) struct MediaProbeRefresh {
    settled: Option<MediaProbeInputs>,
    pending: Option<(u64, MediaProbeInputs)>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MediaProbePlan {
    Reuse,
    Waiting,
    Start(u64),
}
// A host is replaced with Default on document changes. IDs must still be
// unique so an old worker cannot finish the new host's read.
static NEXT_MEDIA_PROBE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
fn same_probe_inputs(a: &MediaProbeInputs, b: &MediaProbeInputs) -> bool {
    a.0.same(&b.0) && a.1 == b.1 && a.2 == b.2 && a.3 == b.3
}
impl MediaProbeRefresh {
    pub(crate) fn plan(&mut self, inputs: MediaProbeInputs) -> MediaProbePlan {
        if self
            .settled
            .as_ref()
            .is_some_and(|old| same_probe_inputs(old, &inputs))
        {
            return MediaProbePlan::Reuse;
        }
        if self.pending.is_some() {
            return MediaProbePlan::Waiting;
        }
        let serial = NEXT_MEDIA_PROBE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.pending = Some((serial, inputs));
        MediaProbePlan::Start(serial)
    }
    /// Settle only a current completion. The caller publishes Unknown on a
    /// current error, so it never rebinds an older observation to new inputs.
    pub(crate) fn finish(&mut self, serial: u64, latest: Option<&MediaProbeInputs>) -> bool {
        if self
            .pending
            .as_ref()
            .is_none_or(|(pending, _)| *pending != serial)
        {
            return false;
        }
        let (_, inputs) = self.pending.take().unwrap();
        if latest.is_none_or(|latest| !same_probe_inputs(&inputs, latest)) {
            return false;
        }
        self.settled = Some(inputs);
        true
    }
}

pub(crate) fn panel_context_location(panel: &str) -> Option<&'static str> {
    match panel {
        "inspector" => Some("inspector:context"),
        "fxbrowser" | "layer-effects" => Some("effects:context"),
        _ => None,
    }
}

pub(crate) fn window_slot(
    owner: Option<&WeakEntity<Controller>>,
    id: &str,
    tokens: &pm_design::Tokens,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    owner
        .and_then(|owner| owner.update(cx, |v, cx| v.slot_elements(id, tokens, window, cx)).ok())
        .unwrap_or_default()
}

/// The viewer overlays a native Metal layer and must join each shell repaint,
/// including the loading reveal, even when its panel publication is unchanged.
/// The Agent panel hosts AppKit push buttons (`Open`, `Show in Finder`,
/// `Answer`) inside its own scrolling conversation view; caching its GPUI
/// paint prevents `NativeControl` slots from restaging on wheel scroll,
/// causing buttons to vanish, lag, or miss clicks.
/// The timeline's body can reuse its retained paint.
/// A custom panel that holds the picture (`live`) is as the viewer is.
pub(crate) fn fixed_body_view(id: &str, view: &Entity<SurfaceView>, live: bool) -> AnyElement {
    if live || matches!(id, "viewer" | "agent") {
        view.clone().into_any_element()
    } else {
        view.clone()
            .cached(StyleRefinement::default().size_full())
            .into_any_element()
    }
}

/// How long a panel's scroll thumb stays after the last scroll.
const SCROLL_THUMB_HOLD: std::time::Duration = std::time::Duration::from_millis(900);
/// The original app's scrollbar: 9 pt across, its thumb inset 2 pt within it.
const SCROLL_BAR: f32 = 9.;
const SCROLL_THUMB_INSET: f32 = 2.;

/// A panel body's overlay scroll thumb (the original app's thin one: 9 pt,
/// inset 2 pt, text ink at `translucency.faint`), when its content is taller
/// than its slot: for `SCROLL_THUMB_HOLD` after the last scroll, or always
/// where the system shows scrollbars. A view of its own: a wheel step draws
/// it again without notifying the Controller, whose observers are the whole
/// app's, and one timer hides it however many steps a gesture made.
pub(crate) struct PanelThumb {
    handle: ScrollHandle,
    width: f32,
    height: f32,
    look: ThumbLook,
    scrolled_at: Option<std::time::Instant>,
    hides: Option<gpui::Task<()>>,
    /// The panel's offset the thumb was last drawn for.
    at: gpui::Pixels,
}
/// What a thumb takes from the panel's tokens.
#[derive(Clone, Copy)]
struct ThumbLook {
    ink: gpui::Rgba,
    least: f32,
    border: f32,
}
impl PanelThumb {
    /// Panel `id`'s thumb in `thumbs` for a slot of `width` × `height`, made
    /// on first use. Its parent draws it in the same frame.
    pub(crate) fn sync(
        thumbs: &mut BTreeMap<String, Entity<Self>>,
        id: &str,
        handle: &ScrollHandle,
        (width, height): (f32, f32),
        t: &pm_design::Tokens,
        cx: &mut App,
    ) -> Entity<Self> {
        let look = ThumbLook {
            ink: pm_shell::kit::ink(t.colors.text, t.translucency.faint * 0.8),
            least: t.metrics.hit,
            border: t.metrics.border,
        };
        if let Some(thumb) = thumbs.get(id) {
            thumb.update(cx, |v, _| {
                (v.width, v.height, v.look) = (width, height, look);
            });
            return thumb.clone();
        }
        let thumb = cx.new(|_| Self {
            handle: handle.clone(),
            width,
            height,
            look,
            scrolled_at: None,
            hides: None,
            at: px(0.),
        });
        thumbs.insert(id.into(), thumb.clone());
        thumb
    }
    /// The panel scrolled, or was scrolled on at its end: the thumb follows,
    /// and goes once it stops.
    pub(crate) fn scrolled(&mut self, cx: &mut Context<Self>) {
        // Nothing to scroll shows no thumb.
        if self.handle.max_offset().y <= px(0.5) {
            return;
        }
        // On the executor's clock, which the hold's timer runs on (a test's
        // fake clock included).
        self.scrolled_at = Some(cx.background_executor().now());
        // A flick goes on for a while once the panel is at its end: the
        // thumb that shows is already right.
        if self.hides.is_none() || self.handle.offset().y != self.at {
            cx.notify();
        }
        if self.hides.is_some() {
            return;
        }
        self.hides = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(left) = this.update(cx, |v, cx| v.left(cx)) else {
                    return;
                };
                if left.is_zero() {
                    let _ = this.update(cx, |v, cx| {
                        v.hides = None;
                        cx.notify();
                    });
                    return;
                }
                cx.background_executor().timer(left).await;
            }
        }));
    }
    /// Whether the last scroll still keeps the thumb up.
    pub(crate) fn held(&self, cx: &App) -> bool {
        !self.left(cx).is_zero()
    }
    /// How much of the hold is left.
    fn left(&self, cx: &App) -> std::time::Duration {
        let now = cx.background_executor().now();
        self.scrolled_at.map_or(std::time::Duration::ZERO, |at| {
            SCROLL_THUMB_HOLD.saturating_sub(now.saturating_duration_since(at))
        })
    }
}
impl Render for PanelThumb {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.at = self.handle.offset().y;
        let thumb = div().absolute();
        let max = f32::from(self.handle.max_offset().y);
        let shown = self.held(cx) || !cx.should_auto_hide_scrollbars();
        if !shown || max <= 0.5 || self.height <= 0. {
            return thumb;
        }
        let length = (self.height * self.height / (self.height + max)).max(self.look.least);
        let offset = (-f32::from(self.handle.offset().y)).clamp(0., max);
        let top = (self.height - length) * offset / max;
        let thick = SCROLL_BAR - SCROLL_THUMB_INSET * 2.;
        thumb
            .debug_selector(|| "panel-thumb".into())
            .top(px(top + SCROLL_THUMB_INSET))
            .left(px(self.width - thick - SCROLL_THUMB_INSET - self.look.border * 2.))
            .w(px(thick))
            .h(px((length - SCROLL_THUMB_INSET * 2.).max(thick)))
            .rounded(px(thick / 2.))
            .bg(self.look.ink)
    }
}
/// Rows the font picker lists at once; typing narrows the rest.
const FONT_PAGE: usize = 80;
/// Rows the 3D model part picker lists at once; typing narrows the rest.
const PART_PAGE: usize = 120;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PartMenuView {
    #[default]
    Tree,
    ByMaterial,
    Modified,
}
pub struct PartMenuState {
    pub runtime: Arc<Builtins>,
    pub request_id: u64,
    pub layer: String,
    pub current: Option<String>,
    pub parts: Vec<Value>,
    pub view: PartMenuView,
    pub show_raw: bool,
}

fn parse_hex_rgb(hex: &str) -> Option<u32> {
    let hex = hex.strip_prefix('#')?;
    (hex.len() == 6).then(|| u32::from_str_radix(hex, 16).ok()).flatten()
}

fn build_part_choices(state: &PartMenuState) -> Vec<pm_shell::transient::Choice> {
    use pm_shell::transient::Choice;
    let mut choices = Vec::new();
    let modified_count = state
        .parts
        .iter()
        .filter(|p| p["modified"] == true)
        .count();
    let distinct_materials: std::collections::BTreeSet<&str> = state
        .parts
        .iter()
        .filter_map(|p| p["material"].as_str())
        .filter(|m| !m.is_empty())
        .collect();
    let has_trimmed = state
        .parts
        .iter()
        .any(|p| p["label"].as_str() != p["rawName"].as_str());

    // Whole Model sits at the very top with checkmark when no sub-part is active.
    choices.push(
        Choice::new("Whole Model", "partPick:__whole__")
            .checked(state.current.is_none())
            .with_hover("partHover:"),
    );

    // Compact in-place filter/view toggles (keep the menu open via `stays(true)`).
    if modified_count > 0 || distinct_materials.len() >= 2 || has_trimmed {
        if state.view != PartMenuView::Tree {
            choices.push(
                Choice::new("Show All Parts (Tree)", "partFilter:tree")
                    .within("View")
                    .stays(true),
            );
        }
        if distinct_materials.len() >= 2 && state.view != PartMenuView::ByMaterial {
            choices.push(
                Choice::new("Group by Material", "partFilter:material")
                    .within("View")
                    .stays(true),
            );
        }
        if modified_count > 0 && state.view != PartMenuView::Modified {
            choices.push(
                Choice::new(
                    format!("Modified Only ({modified_count})"),
                    "partFilter:modified",
                )
                .within("View")
                .with_modified(true)
                .stays(true),
            );
        }
        if has_trimmed {
            choices.push(
                Choice::new(
                    if state.show_raw {
                        "Use Clean Names"
                    } else {
                        "Show Raw Node Names"
                    },
                    "partFilter:raw",
                )
                .within("View")
                .stays(true),
            );
        }
    }

    let make_row = |part: &Value, category: &str, indent: u8| -> Option<Choice> {
        let key = part["v"].as_str()?;
        let clean = part["label"].as_str().unwrap_or("Part");
        let raw = part["rawName"].as_str().unwrap_or(clean);
        let material = part["material"].as_str();
        let label = if state.show_raw { raw } else { clean };
        let mut aliases = Vec::new();
        if raw != label {
            aliases.push(raw.to_owned());
        }
        if clean != label {
            aliases.push(clean.to_owned());
        }
        if let Some(mat) = material
            && !mat.is_empty()
            && mat != label
        {
            aliases.push(mat.to_owned());
        }
        let mut choice = Choice::new(label, format!("partPick:{key}"))
            .checked(state.current.as_deref() == Some(key))
            .within(category)
            .with_indent(indent)
            .with_modified(part["modified"] == true)
            .with_hover(format!("partHover:{}:{key}", state.layer))
            .with_aliases(aliases);
        if let Some(rgb) = part["swatch"].as_str().and_then(parse_hex_rgb) {
            choice = choice.with_swatch(rgb);
        }
        Some(choice)
    };

    match state.view {
        PartMenuView::Tree => {
            for part in &state.parts {
                let depth = part["depth"].as_u64().unwrap_or(0).min(6) as u8;
                if let Some(choice) = make_row(part, "Parts", depth) {
                    choices.push(choice);
                }
            }
        }
        PartMenuView::ByMaterial => {
            let mut grouped: std::collections::BTreeMap<String, Vec<&Value>> = Default::default();
            for part in &state.parts {
                let group = part["material"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Structure / Groups")
                    .to_owned();
                grouped.entry(group).or_default().push(part);
            }
            for (group, items) in grouped {
                let header = format!("{group} ({})", items.len());
                for part in items {
                    if let Some(choice) = make_row(part, &header, 0) {
                        choices.push(choice);
                    }
                }
            }
        }
        PartMenuView::Modified => {
            for part in state.parts.iter().filter(|p| p["modified"] == true) {
                if let Some(choice) = make_row(part, "Modified", 0) {
                    choices.push(choice);
                }
            }
        }
    }
    choices
}
#[derive(Default)]
pub struct Host {
    /// The font picker's open request: the panel's runtime and the request
    /// it answers when a face is chosen (or nothing).
    pub font_pick: Option<(Arc<Builtins>, u64)>,
    /// The 3D model part picker's open request and in-place filter state.
    pub part_pick: Option<PartMenuState>,
    /// The Agent panel's open menu: its runtime, the request it answers,
    /// and each row's `(value, optional deleteValue)`.
    agent_pick: Option<(
        Arc<Builtins>,
        u64,
        Vec<(Value, Option<Value>)>,
        Option<pm_shell::transient::ComposerPicker>,
    )>,
    /// That menu was asked for by typing in the composer ("/", "@"): the
    /// panel whose composer has the keyboard back when it closes.
    agent_typed: Option<String>,
    /// The Agent panel is in the workspace's docks (pinned), and whether its
    /// toolbar item has parked it (hidden, its place kept).
    pub agent_docked: bool,
    pub agent_shown: bool,
    /// The docked Agent panel is narrower than its composer's full row
    /// (`AGENT_FULL_ROW`): the composer takes its narrowest fit.
    pub agent_at_minimum_width: bool,
    /// An extension closed the docked Agent (its own toggle): it goes away,
    /// not back to its popover as when the person closes its tab.
    pub agent_closed_by_extension: bool,
    pub agent_parked: bool,
    pub(crate) agent_working: bool,
    /// Held while an agent works for this window.
    agent_busy: Option<crate::platform::Busy>,
    /// Where the Agent popover was last put down, from its editor's
    /// top-left corner (GPUI points): it reopens there in this window.
    pub agent_place: Option<(f32, f32)>,
    project: Option<String>,
    document: Option<u64>,
    application: bool,
    pub runtime: Option<Arc<Builtins>>,
    pending: BTreeMap<String, Publication>,
    header_plans: pm_builtins::HeaderPlans,
    pub views: BTreeMap<String, Entity<SurfaceView>>,
    /// Layer 3: live v4 extension UI slots embedded inside built-in panels
    /// keyed by `<owner>@slot:<slotId>`.
    pending_slots: BTreeMap<String, Publication>,
    slots: BTreeMap<String, Entity<SurfaceView>>,
    pub natives: crate::v4_view::Natives,
    pub timeline: Option<Entity<crate::timeline_surface::TimelineSurface>>,
    /// Mirrors `TimelineSurface::has_expanded_properties` so `follow_playback`
    /// never re-entrantly borrows `TimelineSurface` during ruler scrubs.
    timeline_expanded_properties: Option<Rc<std::cell::Cell<bool>>>,
    /// The timeline's edit tool, for everything outside the timeline that
    /// asks for it (the menu checkmarks): a scrub or a gesture reaches the
    /// editor from inside the timeline's own update, where reading the
    /// `TimelineSurface` aborts the app (2.0.9's crash).
    pub(crate) timeline_edit_tool: Option<Rc<std::cell::Cell<pm_panel_timeline::EditTool>>>,
    /// Where the shell last placed the timeline panel, and its header height;
    /// `None` while it isn't drawn. The native playhead and timecode follow it.
    pub timeline_place: Option<(pm_shell::layout::Rect, f32)>,
    /// The tokens the timeline draws with (its scopes and chrome over the
    /// window's): the playing head reads them as the paused one does.
    pub timeline_tokens: Option<pm_design::Tokens>,
    /// The viewer panel's rect (its bar is the top `metrics.header`), for the
    /// bar's native timecode layer while playing.
    pub viewer_place: Option<pm_shell::layout::Rect>,
    /// Where the gizmos last drew the viewer. Kept apart from `viewer_place`,
    /// which each layout pass clears: comparing against that redrew the
    /// gizmos every pass, and their notify asked for the next frame forever.
    pub gizmo_place: Option<pm_shell::layout::Rect>,
    pub(crate) frame_outline: crate::playback::FrameOutline,
    pub gizmos: Option<Entity<crate::gizmo::GizmoSurface>>,
    /// The window's open panels, and closed built-ins whose isolates are going.
    pub(crate) open: BTreeSet<String>,
    parking: BTreeSet<String>,
    unparking: BTreeSet<String>,
    memory_recovery: BTreeMap<String, MemoryRecovery>,
    /// The clip painters' revision the timeline last asked for.
    painters: u64,
    /// v4 extensions' viewer overlays (`overlays.viewer`).
    pub overlays: Option<Entity<crate::viewer_overlays::ViewerOverlays>>,
    pub comments: Option<Entity<crate::comments::CommentsSurface>>,
    /// A watcher's comments on what they were sent, their switch in the
    /// viewer's header, and their pins on the timeline.
    pub(crate) link_notes: Option<Entity<crate::review::notes::LinkNotes>>,
    client_switch: Option<Entity<crate::review::notes::Switch>>,
    /// Comments on the interface, in a window over this one while in use.
    pub interface_comments: Option<Entity<crate::comments::CommentsSurface>>,
    pub(crate) comment_layer: Option<WindowHandle<crate::comment_layer::Layer>>,
    /// The editor window that layer lies over.
    pub(crate) comment_parent: Option<AnyWindowHandle>,
    clock: crate::playback::PanelClock,
    /// The frame (ticks) Properties last followed while playing.
    followed: Option<i64>,
    /// When Properties last followed while playing (`FOLLOW_EVERY` apart).
    followed_at: Option<std::time::Instant>,
    /// A ruler scrub is under way (the timeline says); `scrubbed`: the time
    /// moved during it, so the other panels hear it once it ends.
    pub(crate) scrubbing: bool,
    scrubbed: bool,
    /// The last time a scrub asked for: written to the kernel when it ends.
    pub(crate) scrub_time: Option<f64>,
    /// Rate-limits background gizmo pose evaluations during active ruler scrubs.
    scrub_gizmo_at: Option<std::time::Instant>,
    /// Deduplicates `host.publish_time(time, playing)` across identical playback ticks.
    last_published_time: Option<(i64, bool)>,
    headers: BTreeMap<String, Entity<crate::v4_view::HeaderView>>,
    /// Each panel body's scroll (owner request 2026-11-14: side panels
    /// scroll when their content is taller than their slot), kept across
    /// splitter drags and tab switches.
    scrolls: BTreeMap<String, ScrollHandle>,
    /// Each side panel's body, a cached view: a wheel step on it only
    /// replays its drawing at the new offset (PM-311).
    bodies: BTreeMap<String, Entity<PanelBody>>,
    thumbs: BTreeMap<String, Entity<PanelThumb>>,
    pub(crate) ready: BTreeSet<String>,
    generations: BTreeMap<String, u64>,
    pub(crate) requests: VecDeque<PlatformRequest>,
    pub windows: BTreeMap<String, AnyWindowHandle>,
    /// The size each panel window was opened at (the Agent popover's, for the
    /// MCP panel tools).
    pub window_sizes: BTreeMap<String, (f32, f32)>,
    opening_windows: BTreeSet<String>,
    #[cfg(test)]
    pub(crate) before_export_mount: Option<async_channel::Receiver<()>>,
    /// When the Agent popover last gave way to a press in its editor (the
    /// toolbar's Agent item among them), so that same press's toggle does
    /// not open it again.
    agent_dismissed: Option<std::time::Instant>,
    /// Select part of the screen is up: the popover stepped aside for it and
    /// is not dismissed by the editor taking key meanwhile.
    agent_picking: bool,
    /// Open floating "Tell the agent…" steer popover for this editor (at most one).
    pub(crate) steer_window: Option<AnyWindowHandle>,
    /// True while a deferred open of the steer popover is already queued.
    pub(crate) steer_opening: bool,
    /// When the steer popover last closed on outside click, so the same click
    /// on the toolbar pill does not immediately reopen it.
    pub(crate) steer_dismissed: Option<std::time::Instant>,
    /// The Settings page the next show asks for (Keyboard Shortcuts…).
    pub settings_page: Option<String>,
    /// Settings › Extensions › History: the versions of the extension whose
    /// page asked last, by its id, and what its files wait on the person's
    /// OK for (permission names).
    pub(crate) extension_history: Option<(String, Value, Vec<String>)>,
    /// The watch that reads that History again when it changes: a newer
    /// one ends the older.
    pub(crate) history_watch: u64,
    /// A section Settings asked to scroll to while its window still opened:
    /// the form takes it once made.
    pub(crate) settings_reveal: Option<String>,
    /// The Settings window's AppKit chrome while this editor hosts it, and
    /// where its back and forward go (PM-375).
    pub settings_chrome: Option<std::rc::Rc<pm_shell::settings_window::SettingsChrome>>,
    pub(crate) settings_history: crate::settings_window::History,
    #[cfg(not(target_os = "macos"))]
    pending_settings_sidebar: Option<Value>,
    pub(crate) settings_form: Option<crate::settings_window::form::Form>,
    /// The Export sheet's settings, in the same form.
    pub(crate) export_form: Option<crate::export_form::ExportForm>,
    /// This editor's entity while it hosts Settings (its picker lists the
    /// other editors' projects without reading this one, being updated).
    pub(crate) settings_me: Option<gpui::EntityId>,
    /// Hears the Settings window close however it closes (its close button,
    /// ⌘W), so a closed window is forgotten and nothing shows it again
    /// (PM-397).
    pub(crate) settings_watch: Option<gpui::Subscription>,
    pub export_job: Option<crate::export_coordinator::Job>,
    pub export_preview: Option<crate::export_coordinator::Preview>,
    pub export_retry: Option<crate::export_coordinator::Frozen>,
    pub export_destination: Option<crate::export_coordinator::Destination>,
    /// What the extensions following exports were told.
    pub(crate) exports: crate::extension_exports::Following,
    /// Projects whose offline clips the person chose to export without, this
    /// session: their later exports go without them and say so, not asking again.
    pub export_without_offline: BTreeSet<String>,
    /// The next export may draw clips from their small copies: just asked.
    pub(crate) export_small: bool,
    /// Asking other people of a shared project to render it.
    pub(crate) asking: crate::collab::ask_render::Asking,
    /// What the Export sheet offers of review links.
    pub(crate) sending: crate::review::sending::sheet::Sheet,
    pub media_runtime: pm_panel_media::readiness::ObservedRuntime,
    media_probes: Arc<pm_builtins::delivery::MediaProbes>,
    /// The last settled observations and the single worker reading media.
    media_probe_refresh: MediaProbeRefresh,
    /// Whether the cached readiness belongs to the current resolved inputs.
    pub(crate) media_observation_current: bool,
    /// Bumped whenever published readiness changes: what the status line's
    /// offline count is kept by (`FrameFacts::offline`).
    pub media_observed: u64,
    /// The open project's footage that plays from a small copy, its original
    /// not on this Mac.
    pub(crate) small: Arc<BTreeSet<String>>,
    updating: bool,
    // A queued full update takes precedence over a view or clock update.
    again: Option<bool>,
    /// The panels on screen (`shown_panels`), and the built-ins that waited
    /// while a pointer gesture was under way (`crate::gesture_publish`).
    pub(crate) shown: BTreeSet<String>,
    pub(crate) deferral: crate::gesture_publish::Deferral,
    /// The status line asked for the missing files; the next update hands it
    /// to the panels' workers (never their locks on the main thread).
    pub(crate) show_missing: bool,
    /// The application Agent panel's runs while a project is open.
    agent_carry: Option<pm_builtins::AgentCarry>,
    /// Cached copy of `Editor::controls` synced from the shell so render-time
    /// panel/slot mounting never re-entrantly reads `Editor` while it updates.
    pub(crate) controls: pm_design::ControlStyleRegistry,
    /// Cached copy of `Editor::chrome.timeline` synced from the shell.
    pub(crate) timeline_chrome: pm_shell::control_plane::TimelineChromeOverride,
    pub(crate) clip_styles: Arc<pm_panel_timeline::render::ClipStyles>,
    pub(crate) timecode_style: pm_panel_timeline::render::TimecodeStyle,
    pub(crate) timeline_style_scope: Option<(u64, Option<String>)>,
    /// Cached copy of `Editor::interface_mods_fact()` synced from the shell for Settings.
    pub(crate) interface_mods: Value,
    /// The interfaces on the shelf as Settings lists them, and the shelf's
    /// change they were read at.
    pub(crate) shelved_interfaces: (u64, Vec<Value>),
    /// The picture of the interface about to be taken for Settings.
    pub(crate) interface_picture: Option<Task<()>>,
    /// Cached copy of `Editor::hidden_panel_headers()` synced from the shell so render-time
    /// panel mounting never re-entrantly reads `Editor` while it is already being updated.
    pub(crate) hidden_panel_headers: std::collections::BTreeSet<String>,
}
fn media_stamp(published: &pm_kernel::Published) -> pm_panel_media::Stamp {
    pm_panel_media::Stamp {
        project: published.project.clone(),
        document: published.snapshot.doc_id,
        revision: published.revision(),
    }
}
impl Controller {
    pub fn start_builtins(&mut self, cx: &mut Context<Self>) {
        let application = self.session.is_none();
        let project = self
            .session
            .as_ref()
            .map(|s| s.project.clone())
            .unwrap_or_else(|| "builtin-application".into());
        let document = self.published.as_ref().map(|p| p.snapshot.doc_id);
        if self.builtins.project.as_ref() == Some(&project)
            && self.builtins.document == document
            && self.builtins.application == application
        {
            return;
        }
        self.host.borrow_mut().set_contributed_bindings(
            "native.agent.cite.",
            [crate::v4_quote::cite_binding()],
        );
        if let Some(job) = &self.builtins.export_job {
            job.cancel.store(true, std::sync::atomic::Ordering::Release);
        }
        // Its clips are in the project that was open.
        self.stop_cutting();
        let mut carry = self.builtins.agent_carry.take();
        if let Some(runtime) = self.builtins.runtime.take() {
            carry = carry.or_else(|| runtime.carry_agent());
            runtime.close();
        }
        let windows = std::mem::take(&mut self.builtins.windows);
        if let Some(steer) = self.builtins.steer_window.take() {
            let _ = steer.update(cx, |_, w, _| w.remove_window());
        }
        self.builtins.steer_opening = false;
        self.builtins.steer_dismissed = None;
        // The Settings window stays open across the restart: its chrome,
        // where its back and forward go, and that this editor hosts it.
        if let Some(form) = &mut self.builtins.settings_form {
            form.reset();
        }
        let settings = (
            self.builtins.settings_chrome.take(),
            self.builtins.settings_form.take(),
            std::mem::take(&mut self.builtins.settings_history),
            self.builtins.settings_me.take(),
            self.builtins.settings_watch.take(),
        );
        let ui_mods = (
            self.builtins.controls.clone(),
            self.builtins.timeline_chrome.clone(),
            self.builtins.interface_mods.clone(),
        );
        self.builtins = Host::default();
        self.builtins.windows = windows;
        (
            self.builtins.settings_chrome,
            self.builtins.settings_form,
            self.builtins.settings_history,
            self.builtins.settings_me,
            self.builtins.settings_watch,
        ) = settings;
        (
            self.builtins.controls,
            self.builtins.timeline_chrome,
            self.builtins.interface_mods,
        ) = ui_mods;
        self.builtins.agent_carry = carry;
        self.builtins.project = Some(project.clone());
        self.builtins.document = document;
        self.builtins.application = application;
        if !application {
            let delegate = Rc::new(ControllerDelegate(cx.entity().downgrade()));
            let tokens = self.host.borrow().tokens.clone();
            let controls = self.builtins.controls.clone();
            let (kernel, outline) = (self.kernel.clone(), self.builtins.natives.outline.clone());
            let offline = self.offline_media();
            let surface = cx.new(|cx| {
                let mut ts = crate::timeline_surface::TimelineSurface::new_with_controls(
                    kernel,
                    project.clone(),
                    tokens,
                    controls,
                    delegate,
                    outline,
                    offline,
                    cx,
                );
                let show_footer = self.builtins.timeline_chrome.show_footer.unwrap_or(false);
                let show_zoom = self
                    .builtins
                    .timeline_chrome
                    .show_zoom_slider
                    .unwrap_or(true);
                ts.set_footer_visibility(show_footer, show_zoom, cx);
                ts
            });
            self.builtins
                .natives
                .views
                .borrow_mut()
                .insert("timeline".into(), surface.clone().into());
            self.builtins.timeline_expanded_properties =
                Some(surface.read(cx).expanded_properties_flag());
            self.builtins.timeline_edit_tool = Some(surface.read(cx).edit_tool_cell());
            self.builtins.timeline = Some(surface);
            let host = Rc::new(ControllerDelegate(cx.entity().downgrade()));
            let (kernel, tokens) = (self.kernel.clone(), self.host.borrow().tokens.clone());
            let gizmos =
                cx.new(|_| crate::gizmo::GizmoSurface::new(kernel, project.clone(), tokens, host));
            self.builtins
                .natives
                .views
                .borrow_mut()
                .insert("viewer.gizmos".into(), gizmos.clone().into());
            self.builtins.gizmos = Some(gizmos);
            let controller = cx.entity().downgrade();
            *self.builtins.natives.gain_preview.borrow_mut() = Some(controller.clone());
            *self.builtins.natives.sample_color.borrow_mut() = Some(Rc::new(move |at, cx| {
                let owner = controller.upgrade().ok_or("Editor closed")?;
                let v = owner.read(cx);
                if flip::is_on(v) {
                    return Err("Go to Mine to pick a color".into());
                }
                let slot = v
                    .host
                    .borrow()
                    .viewer_rect
                    .get()
                    .ok_or("Viewer is not visible")?;
                let scale = v.view.scale.get();
                let x = (f64::from(f32::from(at.x) - slot.x)
                    - (slot.w as f64 - v.dimensions[0] * scale) / 2.
                    - v.view.shown_pan()[0])
                    / scale;
                let y = (f64::from(f32::from(at.y) - slot.y)
                    - (slot.h as f64 - v.dimensions[1] * scale) / 2.
                    - v.view.shown_pan()[1])
                    / scale;
                if !x.is_finite()
                    || !y.is_finite()
                    || x < 0.
                    || y < 0.
                    || x >= v.dimensions[0]
                    || y >= v.dimensions[1]
                {
                    return Err("Click inside the composition".into());
                }
                let viewer = v.viewer.as_ref().ok_or("Viewer unavailable")?;
                let time = pm_protocol::common::Ticks::new(
                    (v.time() * pm_protocol::common::TICKS_PER_SECOND as f64).round() as i64,
                )
                .map_err(|e| e.to_string())?;
                viewer
                    .sample_color(
                        time,
                        pm_protocol::common::Size {
                            width: v.dimensions[0].round() as u32,
                            height: v.dimensions[1].round() as u32,
                        },
                        [x.floor() as u32, y.floor() as u32],
                    )
                    .map_err(|e| e.to_string())
            }));

            let host: Rc<dyn crate::gizmo::Host> =
                Rc::new(ControllerDelegate(cx.entity().downgrade()));
            let tokens = self.host.borrow().tokens.clone();
            let overlays = cx.new(|_| crate::viewer_overlays::ViewerOverlays::new(host, tokens));
            self.builtins
                .natives
                .views
                .borrow_mut()
                .insert("viewer.overlays".into(), overlays.clone().into());
            self.builtins.overlays = Some(overlays);
            let host: Rc<dyn crate::gizmo::Host> =
                Rc::new(ControllerDelegate(cx.entity().downgrade()));
            let (kernel, tokens) = (self.kernel.clone(), self.host.borrow().tokens.clone());
            let comments = cx.new(|_| {
                crate::comments::CommentsSurface::new(kernel, project.clone(), tokens.clone(), host.clone())
            });
            let editor = cx.entity().downgrade();
            let clients = cx.new(|cx| crate::review::notes::LinkNotes::new(editor, host, comments.clone(), tokens, cx));
            self.builtins.natives.views.borrow_mut().insert("viewer.comments".into(), clients.clone().into());
            let switch = cx.new(|cx| crate::review::notes::Switch::new(clients.clone(), cx));
            self.builtins.natives.views.borrow_mut().insert(crate::review::notes::SWITCH.into(), switch.clone().into());
            self.builtins.client_switch = Some(switch);
            self.builtins.link_notes = Some(clients);
            comments.update(cx, |c, cx| c.refresh(cx));
            self.builtins.comments = Some(comments);
            let host: Rc<dyn crate::gizmo::Host> =
                Rc::new(ControllerDelegate(cx.entity().downgrade()));
            let (kernel, tokens) = (self.kernel.clone(), self.host.borrow().tokens.clone());
            let comments = cx.new(|_| {
                crate::comments::CommentsSurface::new(kernel, project.clone(), tokens, host).over_interface()
            });
            comments.update(cx, |c, cx| c.refresh(cx));
            self.builtins.interface_comments = Some(comments);
            if flip::is_on(self) {
                flip::look::put(self, cx);
            }
        }
        self.start_extensions(cx);
        let (tx, rx) = async_channel::bounded(1);
        let wake = move || {
            let _ = tx.try_send(());
        };
        let created = if application {
            Builtins::application(self.kernel.clone(), wake, self.builtins.agent_carry.take())
        } else {
            Builtins::new(self.kernel.clone(), &project, wake)
        };
        let mut runtime = match created {
            Ok(runtime) => runtime,
            Err(e) => {
                self.message = format!("Panels could not start: {e}");
                self.settled(&project);
                return;
            }
        };
        runtime.set_presets_folder(&self.mcp.profile);
        runtime.set_fetch(crate::ext_capabilities::web_fetch);
        runtime.set_anchor_lookup(|published, layers, time| {
            crate::text_host::query(published, |q| pm_builtins::anchor_preset(q, layers, time))
                .ok()
                .flatten()
        });
        let mut environment = pm_agents::launch::Environment::current(
            self.mcp.profile.clone(),
            pm_mcp::catalog::names(),
            pm_mcp::catalog::composition_names(),
        );
        // A visual reply is a web page, which not every system can show.
        let visuals = pm_compat_host::visual::available();
        runtime.set_visual_viewer(visuals);
        if !visuals {
            for tools in [&mut environment.tools, &mut environment.composition_tools] {
                tools.retain(|tool| tool != "publish_visual_reply");
            }
        }
        environment.user_mcp = crate::user_mcp::switch(cx);
        environment.runtime_updates = crate::updates::runtime_updates(cx);
        // The development switch: Settings › Providers (keys of the person's
        // own) and the fake model. Shipping builds leave it off.
        let switch = cfg!(feature = "aero-trial")
            || (cfg!(debug_assertions)
                && (environment
                    .vars
                    .get("PM_AERO_DEV")
                    .is_some_and(|value| value == "1")
                    || self.mcp.profile.join("aero-dev").is_file()));
        let profile = self.mcp.profile.clone();
        let (environment, open) =
            agent_environment(environment, crate::cloud::aero_account(cx), switch, profile);
        // Resolve only current assets through the same media catalogue as MCP.
        let media_kernel = self.kernel.clone();
        let of = self.mcp.profile.clone();
        runtime.set_agent_original(Arc::new(move |project, asset| {
            let published = media_kernel.published(project)?;
            published.snapshot.root()?.get("assets")?.get(asset)?;
            crate::media::sources(&published, &of).ok()?.remove(asset)
        }));
        let profile = environment.profile.clone();
        cx.background_executor()
            .spawn(async move { pm_agents::launch::clear_leftovers(&profile) })
            .detach();
        runtime.set_agent_environment(environment, open);
        runtime.set_agent_media_preview(Arc::new(crate::media_thumbs::reply_preview));
        let coedit_host = self.mcp.clone();
        runtime.set_agent_completion(Arc::new(move |operation, project, run, payload| {
            if operation == "begin" {
                coedit_host.begin_builtin_turn(project, run);
            }
            crate::mcp::completion(operation, project, run, payload)
        }));
        runtime.set_agent_notices(crate::notifications::sink(self.window_key));
        crate::media_thumbs::set_agent_cache(self.profile.join("caches").join("agent-thumbnails"));
        runtime.share_effect_clipboard(crate::extensions::effect_clipboard());
        let mut tickets = vec![];
        for panel in BUILTIN_PANELS.iter() {
            if pm_builtins::SCREENS.contains(&panel.id.as_str()) || (application && !panel.application) {
                continue;
            }
            if panel.parks && runtime.defer_mount(&panel.id) {
                continue;
            }
            tickets.push((panel.id.clone(), runtime.mount(&panel.id)));
        }
        if let Some(host) = &self.extensions.host {
            runtime.confine_store(host.store_admission());
        }
        let runtime = Arc::new(runtime);
        self.builtins.runtime = Some(runtime.clone());
        // The window's timeline columns, set before its panels started.
        let window_timeline = &self.builtins.timeline_chrome;
        let mut window = serde_json::Map::new();
        if let Some(columns) = &window_timeline.effective_columns() {
            window.insert("columns".into(), json!(columns));
            window.insert(
                "showColumnHeaders".into(),
                json!(window_timeline.show_column_headers.unwrap_or(false)),
            );
        }
        if let Some(grid) = &window_timeline.beat_grid {
            window.insert("beatGrid".into(), json!(grid));
        }
        if window_timeline.linked_audio == Some(true) {
                window.insert("linkedAudio".into(), json!(true));
            }
        if window_timeline.ruler_timecode == Some(true) {
            window.insert("rulerTimecode".into(), json!(true));
        }
            if let Some(style) = &window_timeline.track_headers {
            window.insert("trackHeaders".into(), json!(style));
        }
        runtime.show_interface_timeline(!window_timeline.is_empty());
        if !window.is_empty() {
            runtime.set_window_timeline_chrome(&Value::Object(window));
        }
        if let Some(timeline) = &self.builtins.timeline {
            timeline.update(cx, |timeline, _| timeline.set_outline_runtime(&runtime));
        }
        // Recover may have received the extension publication before this
        // runtime existed. Replay it, including surfaces mounted in Home's
        // retired runtime, even if discovery's revision has not changed.
        self.extensions.panel_runtime_changed();
        if application {
            self.watch_application_screens(&runtime, cx);
        }
        self.drain_extensions(cx);
        self.poll_linked_sync(cx);
        self.wire_effect_desk();
        let check = runtime.clone();
        let mounting = project.clone();
        cx.spawn(async move |this, cx| {
            for (id, ticket) in tickets {
                let result = match ticket {
                    Ok(ticket) => ticket.await.map(|evaluation| evaluation.generation.number),
                    Err(error) => Err(error),
                };
                let _ = this.update(cx, |v, cx| {
                    if !v
                        .builtins
                        .runtime
                        .as_ref()
                        .is_some_and(|r| Arc::ptr_eq(r, &check))
                    {
                        return;
                    }
                    match result {
                        Ok(generation) => {
                            v.builtin_did_mount(&check, id, generation, cx);
                        }
                        // The owner also reports memory failures when there's
                        // no ticket. The wake/drain handles both cases once.
                        Err(error) if error.is_memory() => {}
                        Err(error) => {
                            check.close_panel(&id);
                            v.message = format!("Panel {id} could not start: {error}");
                            eprintln!("{}", v.message);
                        }
                    }
                    v.drain_builtins(cx);
                });
            }
            let _ = this.update(cx, |v, cx| {
                v.settled(&mounting);
                v.bound_open_wait(&mounting, cx);
                cx.notify();
            });
        })
        .detach();
        // Weak: the runtime owns this loop's sender, so a strong handle kept
        // the realms (their isolates) alive after the editor closed.
        let runtime = Arc::downgrade(&runtime);
        cx.spawn(async move |this, cx| {
            while rx.recv().await.is_ok() {
                if this
                    .update(cx, |v, cx| {
                        if v.builtins
                            .runtime
                            .as_ref()
                            .is_some_and(|r| std::ptr::eq(Arc::as_ptr(r), runtime.as_ptr()))
                        {
                            v.poll_linked_sync(cx);
                            v.drain_builtins(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
    /// Every panel of `project` has mounted or failed: the open is over,
    /// unless its viewer waits for effects its extensions are still loading.
    pub(crate) fn settled(&mut self, project: &str) {
        if self.settling.as_deref() == Some(project) && self.awaiting_extension_effects() {
            self.extensions.settle_after = Some(project.to_owned());
            return;
        }
        self.finish_open(project);
    }
    /// The open of `project` is over: its panels show it.
    pub(crate) fn finish_open(&mut self, project: &str) {
        if self.settling.as_deref() == Some(project) {
            self.settling = None;
            self.opening_name = None;
            // No panel shows its ghost any more: its picture goes.
            self.ghost_retire();
            self.open_timer.mark("settled", serde_json::json!({}));
            self.busy = None;
            // Bound to the open that brought `project`: they run only if this
            // window still shows it.
            let shown = self.session.as_ref().is_some_and(|s| s.project == project);
            let (run, dropped) = self.after_open.settle(self.settling_open, shown);
            if let Some(note) = dropped {
                self.message = note;
            }
            for (name, args) in run {
                self.host.borrow().send_command(&name, args);
            }
            // Made from dropped files: they import now.
            if !shown {
                drop(crate::new_from_media::take(project));
            } else if crate::new_from_media::waiting(project) {
                self.host
                    .borrow()
                    .send_command("importNewProjectMedia", vec![]);
            }
            if shown && std::mem::take(&mut self.workspace_after_open) {
                self.host.borrow().send_command("bringWorkspace", vec![]);
            }
            if shown && std::mem::take(&mut self.interface_after_open) {
                self.host.borrow().send_command("firstRunInterface", vec![]);
            }
            // Compact one-time startup/open garbage across V8 isolates and
            // return fragmented open-phase malloc magazines once settled.
            if let Some(runtime) = &self.builtins.runtime {
                runtime.memory_pressure();
            }
            if let Some(host) = &self.extensions.host {
                host.memory_pressure();
            }
            let runtime = self.builtins.runtime.clone();
            let _ = std::thread::Builder::new()
                .name("pm-open-relief".into())
                .spawn(move || {
                    pm_engine_service::memory::pressure_relief();
                    std::thread::sleep(std::time::Duration::from_secs(3));
                    if let Some(runtime) = runtime {
                        runtime.memory_pressure();
                    }
                    pm_engine_service::memory::pressure_relief();
                });
        }
    }
    /// A surface extension's first commit landed; its panel can render and its
    /// platform requests are accepted.
    pub fn surface_ready(&mut self, id: String, generation: u64) {
        self.builtins.memory_recovery.remove(&id);
        self.builtins.generations.insert(id.clone(), generation);
        self.builtins.ready.insert(id);
    }
}
impl Host {
    /// The AppKit form showing `page`.
    pub(crate) fn form(&self, page: crate::settings_window::form::Page) -> Option<&crate::settings_window::form::Form> {
        use crate::settings_window::form::Page;
        match page {
            Page::Settings => self.settings_form.as_ref(),
            Page::Export => self.export_form.as_ref().map(|on| &on.form),
        }
    }
    #[cfg(target_os = "macos")]
    pub(crate) fn form_mut(&mut self, page: crate::settings_window::form::Page) -> Option<&mut crate::settings_window::form::Form> {
        use crate::settings_window::form::Page;
        match page {
            Page::Settings => self.settings_form.as_mut(),
            Page::Export => self.export_form.as_mut().map(|on| &mut on.form),
        }
    }
    pub(crate) fn live_panel_header_plans(&self) -> pm_builtins::HeaderPlans {
        self.runtime.as_ref().zip(self.generations.get("panel-header"))
            .map(|(runtime, generation)| runtime.panel_header_plans(*generation)).unwrap_or_default()
    }

    /// Whether a mounted runtime surface (or its pending publication) exists for `id`.
    pub fn has_mounted_surface(&self, id: &str) -> bool {
        self.views.contains_key(id) || self.pending.contains_key(id)
    }

    fn owns_runtime(&self, runtime: &Arc<Builtins>) -> bool {
        self.runtime
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, runtime))
    }

    fn recovery_in_progress_or_failed(&self, id: &str) -> bool {
        matches!(
            self.memory_recovery.get(id),
            Some(MemoryRecovery::Restarting | MemoryRecovery::Failed | MemoryRecovery::NotStarted)
        )
    }
    /// A project's panel that starts when it is shown, and isn't up yet.
    pub(crate) fn starting(&self, id: &str) -> bool {
        self.runtime.is_some()
            && !self.application
            && !self.ready.contains(id)
            && !self.recovery_in_progress_or_failed(id)
            && pm_builtins::builtin_panel(id).is_some_and(|panel| panel.parks)
    }

    fn set_media_observation_current(&mut self, current: bool) {
        if self.media_observation_current != current {
            self.media_observation_current = current;
            self.media_observed += 1;
        }
    }

    /// An unmounted surface: its view and anything it published go with it, so a
    /// rebuilt graph starts from its own first commit.
    /// A panel whose realm is being replaced (a reload or a fork swap) keeps
    /// its view: the old tree stays on screen until the new generation's first
    /// publication installs there. A view built mid-swap missed GPUI's input
    /// until the pane next re-rendered.
    pub fn keep_surface(&mut self, id: &str) {
        self.pending.remove(id);
        self.generations.remove(id);
    }
    pub fn forget_surface(&mut self, id: &str) {
        self.ready.remove(id);
        self.pending.remove(id);
        self.views.remove(id);
        self.headers.remove(id);
        self.generations.remove(id);
    }
}
impl Controller {
    /// The observed media runtime with each video's proxy and optimized
    /// media and Always Play Original, as the pro media service has them.
    fn rendition_runtime(&self, cx: &gpui::App) -> pm_panel_media::readiness::ObservedRuntime {
        use crate::pro_media::Status;
        use pm_panel_media::ProxyStatus;
        let (Some(project), Some(published)) = (
            self.session.as_ref().map(|s| s.project.clone()),
            self.published.as_ref(),
        ) else {
            return self.builtins.media_runtime.clone();
        };
        let status = |s: Status, observed: &ProxyStatus| match s {
            Status::Absent => observed.clone(),
            Status::Queued => ProxyStatus::Queued,
            Status::Creating { percent } => ProxyStatus::Generating { percent },
            Status::Ready => ProxyStatus::Ready {
                version: "generated".into(),
            },
            Status::Failed => ProxyStatus::Failed("The task couldn’t be completed.".into()),
        };
        let transcripts = crate::transcripts::get();
        let small = self.small_copies(cx);
        use crate::collab::sync::Footage;
        let there = match &self.sync.footage {
            Footage::Here => None,
            Footage::Coming(workspace) => Some((workspace.clone(), pm_panel_media::Download::Downloading)),
            Footage::There(workspace) => Some((workspace.clone(), pm_panel_media::Download::Stored)),
        };
        let observed = if self.builtins.media_observation_current {
            self.builtins.media_runtime.clone()
        } else {
            pm_panel_media::readiness::ObservedRuntime::default()
        };
        observed
            .with_posters(
                media_stamp(published),
                self.project_assets()
                    .into_iter()
                    .filter_map(|id| self.thumbs.key(&id).map(|key| (id, key))),
            )
            .with_states(|id, state| {
                let (proxy, optimized) = self.pro_media.status(
                    &project,
                    id,
                    self.media_base
                        .originals
                        .get(id)
                        .map(std::path::PathBuf::as_path),
                );
                state.proxy = status(proxy, &state.proxy);
                state.optimized = status(optimized, &state.optimized);
                state.play_original = self.pro_media.plays_original(&project, id);
                // Footage that plays from its small copy isn't missing, and
                // the copy isn't a proxy the person made.
                if let Some(copy) = small.get(id) {
                    state.availability = pm_panel_media::Availability::Ready;
                    state.proxy = ProxyStatus::Absent;
                    state.small = Some(copy.clone());
                } else if state.availability == pm_panel_media::Availability::Offline
                    && let Some((provider, download)) = there.clone()
                {
                    state.availability = pm_panel_media::Availability::Cloud { provider, download };
                }
                // Transcribe Speech on Import, while it works on the clip.
                use crate::transcripts::Status as Heard;
                use pm_panel_media::TranscriptStatus;
                state.transcript = match transcripts.as_ref().and_then(|t| t.status(&project, id)) {
                    Some(Heard::Waiting) => Some(TranscriptStatus::Waiting),
                    Some(Heard::Transcribing(percent)) => {
                        Some(TranscriptStatus::Transcribing { percent })
                    }
                    _ => None,
                };
            })
    }
    /// Readiness depends only on the media inputs, so an edit that left them
    /// alone moves the observation to its revision without any worker.
    fn probe_builtin_media(&mut self, cx: &mut Context<Self>) {
        let Some(published) = self.published.clone() else {
            return;
        };
        let inputs = crate::media_refresh::Inputs::published(&published);
        if !self.media_refresh.catalog_ready(&inputs) {
            self.builtins.set_media_observation_current(false);
            return;
        }
        let originals = self.media.originals.clone();
        let proxies = self.media.proxies.clone();
        let stamp = media_stamp(&published);
        let serial = match self.builtins.media_probe_refresh.plan((
            inputs,
            originals.clone(),
            proxies.clone(),
            self.media_refresh.observation_epoch(),
        )) {
            MediaProbePlan::Reuse => {
                self.builtins.set_media_observation_current(true);
                self.builtins.media_runtime = self.builtins.media_runtime.clone().rebound(stamp);
                self.builtins.media_observed += 1;
                return;
            }
            MediaProbePlan::Waiting => {
                self.builtins.set_media_observation_current(false);
                return;
            }
            MediaProbePlan::Start(serial) => {
                self.builtins.set_media_observation_current(false);
                serial
            }
        };
        let probes = self.builtins.media_probes.clone();
        cx.spawn(async move |this, cx| {
            let observed = cx
                .background_executor()
                .spawn(async move {
                    pm_builtins::delivery::observe_media(
                        &published.project,
                        &published.snapshot,
                        &originals,
                        &proxies,
                        &probes,
                    )
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                let latest = v
                    .published
                    .as_ref()
                    .map(|p| {
                        (
                            crate::media_refresh::Inputs::published(p),
                            v.media.originals.clone(),
                            v.media.proxies.clone(),
                            v.media_refresh.observation_epoch(),
                        )
                    })
                    .filter(|inputs| v.media_refresh.catalog_ready(&inputs.0));
                if !v
                    .builtins
                    .media_probe_refresh
                    .finish(serial, latest.as_ref())
                {
                    // The one in-flight read finished against older inputs.
                    // Start only the latest read, never a backlog of imports.
                    v.update_builtins(cx);
                    return;
                }
                match observed {
                    Ok(observed) => {
                        v.builtins.media_runtime = match &v.published {
                            Some(p) => observed.rebound(media_stamp(p)),
                            None => observed,
                        };
                    }
                    Err(error) => {
                        v.message = error;
                        // A failed read is settled until the inputs change.
                        // Old readiness is not proof of these new inputs.
                        let unknown = pm_panel_media::readiness::ObservedRuntime::default();
                        v.builtins.media_runtime = match &v.published {
                            Some(p) => unknown.rebound(media_stamp(p)),
                            None => unknown,
                        };
                    }
                }
                v.builtins.media_observed += 1;
                v.update_builtins(cx);
                cx.notify();
            });
        })
        .detach();
    }
    /// `facts` with Settings' file-system reads (Storage's original-app
    /// lock, the Project header's poster) left for `FactsIo::resolve`,
    /// which workers run off the main thread.
    fn facts_deferred(&self, cx: &App) -> (Value, crate::settings_window::FactsIo) {
        let (header, poster) = self.settings_header_deferred(cx);
        let io = crate::settings_window::FactsIo {
            storage: self.storage_settings_io(),
            poster,
        };
        let status = self.viewer.as_ref().map(|v| v.status());
        let playing = self.playing();
        // Auto's measured resolution; 0 until a frame has drawn.
        // Layers left out of the frame on screen, by ID, so Properties can say
        // so on that layer only (3d-studio.md §10).
        let failures: serde_json::Map<String, Value> = status
            .as_ref()
            .map(|s| {
                s.layer_failures
                    .iter()
                    .map(|f| {
                        let why = pm_engine_service::refusal_3d(&f.message);
                        (f.layer.clone(), why.map_or(json!(f.message), |why| json!({"said": format!("{why}.")})))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let effective = status
            .as_ref()
            .map(|s| s.effective_quality)
            .filter(|q| *q > 0.)
            .unwrap_or(1.);
        let interface_mods = self.builtins.interface_mods.clone();
        let facts = json!({"time":self.time(),"playing":playing,"looping":self.playback.looping,
            "channels":crate::viewer2::CHANNELS.iter().find(|(m, _, _)| *m == self.channels).map_or("viewer.showRGB", |(_, _, c)| c),"effectiveQuality":effective,"layerFailures":failures,
            "studioRender": status.as_ref().and_then(|s| s.studio_render),
            "studioRefineProgress":status.as_ref().and_then(|s|s.refine_progress),"studioExportEstimate":status.as_ref().map(|s|&s.export_estimate),"studioDenoiser":if pm_engine_service::studio::OIDN{"oidn"}else{"guided"},"focusPart":self.part_focus.as_ref().map(|(layer,slot,seq)|json!({"layer":layer,"slot":slot,"seq":seq})),"stage":self.view.stage,"review":crate::review::notes::linked(self, cx),"timelineShown":self.timeline_shown,"light":self.host.borrow().tokens.scheme==pm_design::Scheme::Light,
            "mediaSettings":self.media_settings_fact(),"storageSettings":Value::Null,"skimming":self.skimming.on,"reduceInterfaceMotion":pm_shell::reduce_interface_motion(),"evenSidePanels":pm_shell::even_side_panels(),"shortcuts":self.shortcuts_page,"settingsHeader":header,"settingsVersion":crate::updates::current_version(),"updates":crate::updates::available(cx),"cloud":crate::cloud::fact(cx),"workspaces":self.workspaces_fact(cx),"provider":crate::providers::fact(cx),"agentClients":crate::agent_clients::fact(cx),"userMcp":crate::user_mcp::fact(cx),"interfaceMods":interface_mods,
            "tool": json!({ "tool": crate::session::canonical_tool_name(&self.tool), "toolShape": self.shape_variant }),
            "extensionHistory":self.builtins.extension_history.as_ref().map(|(id, versions, waiting)| json!({"id":id,"versions":versions,
                "waiting":(!waiting.is_empty()).then(|| pm_services::surfaces::store::waiting_text(waiting))})),
            // The Agent panel is a popover while its own window is open, a docked panel otherwise.
            "agentPopover":self.builtins.opening_windows.contains("agent")
                || self.builtins.windows.get("agent").is_some_and(|w| cx.windows().contains(w)),
            "agentAtMinimumDockWidth":self.builtins.agent_at_minimum_width});
        let editing_points = matches!(self.tool.as_str(), "toolEditPoints" | "toolBend" | "toolCut");
        let (vector_edit, vector_ghosts) = self
            .builtins
            .gizmos
            .as_ref()
            .map(|gizmo| gizmo.read(cx).vector_facts(editing_points))
            .unwrap_or_default();
        let mut facts = facts;
        if self.builtins.opening_windows.contains("export") || self.builtins.windows.contains_key("export") {
            facts["exportDraft"] = self.export_draft();
        }
        #[cfg(target_os = "linux")]
        if self.engine.refuses_3d() {
            facts["studioRefused"] = json!(true);
        }
        // The active page's own Agent suggestions (pm.workspace.update
        // with agentStarters).
        // Read from the interface fact synced from the shell, never the shell
        // itself: facts are built while the shell may be mid-update.
        facts["look"] = flip::fact(self);
        facts["agentStarters"] = self.builtins.interface_mods["agentStarters"].clone();
        facts["agentChanges"] = self.agent_changes.fact();
        facts["textSelection"] = self.builtins.gizmos.as_ref()
            .and_then(|gizmo| gizmo.read(cx).text_selection())
            .map(|(layer, start, end)| json!({ "layer": layer, "start": start, "end": end }))
            .unwrap_or(Value::Null);
        facts["vectorEdit"] = vector_edit;
        facts["vectorGhosts"] = vector_ghosts;
        (facts, io)
    }
    /// Paused, panels follow the playhead. Playing, only Properties does
    /// (`follow_playback`): the playhead and timecode are CALayers fed from
    /// the display link.
    pub fn tick_builtins(&mut self, cx: &mut Context<Self>) {
        self.tick_builtins_at(self.playing(), self.time(), cx);
    }

    pub(crate) fn tick_builtins_at(&mut self, playing: bool, time: f64, cx: &mut Context<Self>) {
        // Extensions follow playback themselves; the host coalesces the updates.
        if let Some(host) = &self.extensions.host {
            let quantized = if playing {
                (time * 4.0).floor() as i64
            } else {
                (time * 1000.0).round() as i64
            };
            if self.builtins.last_published_time != Some((quantized, playing)) {
                self.builtins.last_published_time = Some((quantized, playing));
                host.publish_time(time, playing);
            }
        }
        self.sync_viewer_stage();
        let due = self.builtins.clock.due(time, playing);
        // Scrubbing the ruler, Properties (and Timeline when it has expanded
        // property rows) follow the time as they do in playback (each new
        // frame, off the main thread); the other panels hear it once the scrub
        // ends. The playhead and timecode are CALayers.
        if self.builtins.scrubbing && !playing {
            if due {
                self.builtins.scrubbed = true;
                let now = std::time::Instant::now();
                if self
                    .builtins
                    .scrub_gizmo_at
                    .is_none_or(|at| now.duration_since(at) >= std::time::Duration::from_millis(80))
                {
                    self.builtins.scrub_gizmo_at = Some(now);
                    if let Some(gizmos) = &self.builtins.gizmos {
                        gizmos.update(cx, |g, cx| g.refresh(cx));
                    }
                    self.refresh_comments(cx);
                }
            }
            self.follow_playback(time, playing, cx);
            return;
        }
        self.builtins.scrub_gizmo_at = None;
        let rested = std::mem::take(&mut self.builtins.scrubbed);
        if !due && !rested {
            if playing {
                self.follow_playback(time, playing, cx);
            }
            return;
        }
        if let Some(gizmos) = &self.builtins.gizmos {
            gizmos.update(cx, |g, cx| g.refresh(cx));
        }
        self.refresh_comments(cx);
        self.update_view_builtins(cx);
    }
    /// Playing or scrubbing, Properties — and Timeline when it shows expanded
    /// property rows — display the evaluated values and at-playhead keyframe
    /// state of each frame (v1's inspector refreshed at 15 Hz): only those
    /// panels publish, once per new frame, one batch at a time off the main
    /// thread, skipping frames while an update is under way rather than
    /// queueing behind playback or ruler scrubs.
    fn follow_playback(&mut self, time: f64, playing: bool, cx: &mut Context<Self>) {
        let Some(frame) = crate::session::frame_start_at(self.rate, time) else {
            return;
        };
        let now = std::time::Instant::now();
        if self.builtins.updating
            || self.builtins.followed == Some(frame)
            || !follow_due(
                self.builtins.followed,
                self.builtins.followed_at,
                frame,
                now,
            )
        {
            return;
        }
        let mut panels: Vec<&'static str> = Vec::with_capacity(2);
        if self.builtins.open.contains("inspector")
            && self.builtins.ready.contains("inspector")
            && follows_selection(self.published.as_deref())
        {
            panels.push("inspector");
        }
        if self.builtins.open.contains("timeline")
            && self.builtins.ready.contains("timeline")
            && self
                .builtins
                .timeline_expanded_properties
                .as_ref()
                .is_some_and(|flag| flag.get())
        {
            panels.push("timeline");
        }
        if panels.is_empty() {
            return;
        }
        self.builtins.followed_at = Some(now);
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        self.builtins.followed = Some(frame);
        let time = frame as f64 / pm_protocol::common::TICKS_PER_SECOND as f64;
        self.builtins.updating = true;
        let check = runtime.clone();
        let started = std::time::Instant::now();
        cx.spawn(async move |this, cx| {
            let tickets = cx
                .background_executor()
                .spawn(async move {
                    panels
                        .into_iter()
                        .filter_map(|panel| {
                            runtime
                                .follow_time(panel, time, playing)
                                .map(|ticket| (panel, ticket))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            for (panel, ticket) in tickets {
                if let Some(Err(error)) = match ticket {
                    Ok(ticket) => Some(ticket.await.map(|_| ())),
                    Err(error) => Some(Err(error)),
                } && error != pm_runtime_v8::Error::Superseded
                {
                    eprintln!("Panel {panel} update: {error}");
                }
            }
            let _ = this.update(cx, |v, cx| {
                if !v
                    .builtins
                    .runtime
                    .as_ref()
                    .is_some_and(|r| Arc::ptr_eq(r, &check))
                {
                    return;
                }
                v.builtins.updating = false;
                {
                    let _span = crate::diag::span("follow.drain");
                    v.drain_builtins(cx);
                }
                crate::diag::line(
                    json!({"follow": "playback", "ms": started.elapsed().as_secs_f64() * 1000.}),
                );
                if let Some(full) = v.builtins.again.take() {
                    v.update_builtins_scoped(full, cx);
                }
            });
        })
        .detach();
    }
    /// What a watcher wrote follows the video it is about.
    pub(crate) fn follow_client(&self, cx: &mut Context<Self>) {
        if let Some(notes) = &self.builtins.link_notes {
            App::notify(cx, notes.entity_id());
        }
    }
    /// The document, the playhead or the tool moved: the viewer's comments
    /// follow.
    pub(crate) fn refresh_comments(&self, cx: &mut Context<Self>) {
        for comments in [&self.builtins.comments, &self.builtins.interface_comments].into_iter().flatten() {
            comments.update(cx, |c, cx| c.refresh(cx));
        }
    }
    /// `review.turn`, `.next`, `.previous`, `.done` and `.dismiss`: a watcher's
    /// comments from the keyboard. False when not one of them.
    pub(crate) fn client_command(&mut self, what: &str, cx: &mut Context<Self>) -> bool {
        use pm_cloud_client::wire::reviews::NoteState;
        let Some(notes) = self.builtins.link_notes.clone() else { return false };
        let does: fn(&mut crate::review::notes::LinkNotes, &mut Context<crate::review::notes::LinkNotes>) = match what {
            "turn" => |notes, cx| notes.turn(cx),
            "next" => |notes, cx| notes.step(1, cx),
            "previous" => |notes, cx| notes.step(-1, cx),
            "done" => |notes, cx| notes.settle(NoteState::Done, cx),
            "dismiss" => |notes, cx| notes.settle(NoteState::Dismissed, cx),
            _ => return false,
        };
        cx.defer(move |cx| notes.update(cx, does));
        true
    }
    /// Escape puts the card away. In the editor's own edit it stands beside
    /// the work, so there what is selected goes first.
    pub(crate) fn close_client_note(&self, cx: &mut Context<Self>) -> bool {
        let Some(notes) = self.builtins.link_notes.clone().filter(|notes| notes.read(cx).shows()) else { return false };
        let selected = self.published.as_ref().is_some_and(|p| !p.selection.layers().is_empty());
        if selected && !flip::is_on(self) {
            return false;
        }
        cx.defer(move |cx| notes.update(cx, |notes, cx| notes.close(cx)));
        true
    }
    /// `comment.open`, `.close`, `.resolve`, `.reopen` and `.delete`, each on
    /// a thread's id: the comments list's rows. False when not one of them.
    pub(crate) fn comment_command(
        &mut self,
        name: &str,
        id: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let (Some(action), Some(mut comments)) =
            (name.strip_prefix("comment."), self.builtins.comments.clone())
        else {
            return false;
        };
        let interface = self.builtins.interface_comments.clone();
        if action == "close" {
            for comments in [Some(comments), interface].into_iter().flatten() {
                comments.update(cx, |c, cx| c.close(cx));
            }
            return true;
        }
        let Some(id) = id else { return false };
        // One on the interface opens there, its panel shown.
        let panel = self.published.as_ref().and_then(|p| {
            let threads = p.snapshot.root()?.get("comments")?.to_value();
            let thread = threads
                .as_array()?
                .iter()
                .find(|t| t.get("id").and_then(pm_model::Value::as_str) == Some(&id))?;
            Some(thread.get("interface")?.get("panel")?.as_str()?.to_owned())
        });
        let mut other = interface;
        if panel.is_some()
            && let Some(on) = other.replace(comments.clone())
        {
            comments = on;
        }
        // A thread of another composition opens there.
        if let Some(panel) = panel {
            if action == "open"
                && let Some(shell) = self.shell.as_ref().and_then(|shell| shell.upgrade())
            {
                let host = self.host.clone();
                // The shell runs this command: it is read after its update.
                cx.defer(move |cx| {
                    if shell.read(cx).region(&panel).is_none() {
                        host.borrow().send_command(&format!("panel:show:{panel}"), vec![]);
                    }
                });
            }
        } else if action == "open"
            && let Some(comp) = self.published.as_ref().and_then(|p| {
                let threads = p.snapshot.root()?.get("comments")?.to_value();
                let thread = threads.as_array()?.iter().find(|t| {
                    t.get("id").and_then(pm_model::Value::as_str) == Some(&id)
                })?;
                Some(thread.get("comp")?.as_str()?.to_owned())
            })
        {
            self.open_builtin_composition(&comp, cx);
        }
        let action = action.to_owned();
        // It reads the controller through its host: after this update.
        cx.defer(move |cx| {
            // One card at a time.
            if action == "open"
                && let Some(other) = other
            {
                if other.read(cx).writing(cx) {
                    other.update(cx, |c, cx| c.unfinished(cx));
                    return;
                }
                other.update(cx, |c, cx| c.close(cx));
            }
            comments.update(cx, |c, cx| match action.as_str() {
                "open" => c.show(id, cx),
                "resolve" => c.resolve(id, true, cx),
                "reopen" => c.resolve(id, false, cx),
                "delete" => c.delete(id, cx),
                _ => {}
            })
        });
        self.sync_comment_layer(cx);
        true
    }
    /// Escape during a drag restores through the kernel gesture that drag owns.
    pub fn cancel_gesture(&mut self, cx: &mut Context<Self>) -> bool {
        let timeline = self.builtins.timeline.clone();
        let gizmos = self.builtins.gizmos.clone();
        let views: Vec<_> = self.builtins.views.values().cloned().collect();
        let mut comments = [self.builtins.interface_comments.clone(), self.builtins.comments.clone()].into_iter().flatten();
        self.mixer_cancel(cx)
            || comments.any(|c| c.update(cx, |c, cx| c.close(cx)))
            || timeline.is_some_and(|t| t.update(cx, |t, cx| t.cancel(cx)))
            || gizmos.is_some_and(|g| {
                // A text session ends here (it reads nothing of this
                // controller, and its keys keep their order, PM-459); a
                // pointer gesture's end reads the controller through its
                // host, so it ends after this update (PM-480).
                if g.update(cx, |g, cx| g.finish_text(false, cx)) {
                    return true;
                }
                if !g.read(cx).gesture_to_cancel() {
                    return false;
                }
                cx.defer(move |cx| {
                    g.update(cx, |g, cx| {
                        g.cancel(cx);
                    })
                });
                true
            })
            || views
                .into_iter()
                .any(|view| view.update(cx, |view, cx| view.cancel_gesture(cx)))
    }
    /// The font picker (v1's): our menu under the field that opened it, a
    /// search over every installed family, each row in its own face, the
    /// current one checked and in view. An agent's pick is claimed by label
    /// as for every panel menu, so no menu is left on screen for it.
    fn font_menu(
        &mut self,
        runtime: &Arc<Builtins>,
        request: &pm_builtins::PlatformRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut families = crate::colour_panel::font_families();
        // The project's own, which this Mac may not have.
        if let (Some(p), Some(fonts)) = (&self.published, crate::text_host::project_fonts()) {
            for family in fonts.families(p.snapshot.doc_id) {
                if !families.iter().any(|f| f.eq_ignore_ascii_case(&family)) {
                    let key = family.to_lowercase();
                    let at = families.partition_point(|f| f.to_lowercase() < key);
                    families.insert(at, family);
                }
            }
        }
        let current = request.input["current"].as_str().unwrap_or_default();
        if let Some(previous) = self.builtins.font_pick.take() {
            previous.0.platform_reply(previous.1, Ok(Value::Null));
        }
        let options: Vec<Value> = families.iter().map(|f| json!({"label": f})).collect();
        if let Some(choice) = pm_shell::agent_menu::claim(
            &pm_shell::agent_menu_windows(&self.host.borrow().window),
            &options,
        ) {
            let family = choice.and_then(|i| families.get(i)).cloned();
            runtime.platform_reply(request.id, Ok(json!(family)));
            return;
        }
        let anchor = request.input["anchor"].as_u64().and_then(|id| {
            let view = self.builtins.views.get(&request.panel)?;
            let b = view.read(cx).anchor_bounds(id)?;
            Some(pm_shell::layout::Rect {
                x: f32::from(b.origin.x),
                y: f32::from(b.origin.y),
                w: f32::from(b.size.width),
                h: f32::from(b.size.height),
            })
        });
        let choices = families
            .iter()
            .map(|f| {
                pm_shell::transient::Choice::new(f.clone(), format!("fontPick:{f}"))
                    .checked(f == current)
                    .in_font(f.clone())
            })
            .collect();
        self.builtins.font_pick = Some((runtime.clone(), request.id));
        let _ = window;
        self.host.borrow_mut().open_menu(
            None,
            choices,
            anchor,
            Vec::new(),
            Some(FONT_PAGE),
            Some(format!("dismissFontPicker:{}", request.id)),
            "Search fonts",
            None,
        );
    }
    /// Searchable 3D Model Part picker: clean prefix-stripped hierarchy,
    /// material swatches, modified indicators, in-place view switches, and
    /// live 3D viewport hover highlighting.
    fn part_menu(
        &mut self,
        runtime: &Arc<Builtins>,
        request: &pm_builtins::PlatformRequest,
        cx: &mut Context<Self>,
    ) {
        if let Some(prev) = self.builtins.part_pick.take() {
            prev.runtime.platform_reply(prev.request_id, Ok(Value::Null));
        }
        let layer = request.input["layer"].as_str().unwrap_or("").to_owned();
        let current = request.input["current"].as_str().map(str::to_owned);
        let parts = request.input["parts"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let anchor = request.input["anchor"].as_u64().and_then(|id| {
            let view = self.builtins.views.get(&request.panel)?;
            let b = view.read(cx).anchor_bounds(id)?;
            Some(pm_shell::layout::Rect {
                x: f32::from(b.origin.x),
                y: f32::from(b.origin.y),
                w: f32::from(b.size.width),
                h: f32::from(b.size.height),
            })
        });
        let state = PartMenuState {
            runtime: runtime.clone(),
            request_id: request.id,
            layer,
            current,
            parts,
            view: PartMenuView::Tree,
            show_raw: false,
        };
        let choices = build_part_choices(&state);
        self.builtins.part_pick = Some(state);
        self.host.borrow_mut().open_menu(
            None,
            choices,
            anchor,
            Vec::new(),
            Some(PART_PAGE),
            Some(format!("dismissPartPicker:{}", request.id)),
            "Search parts or materials",
            None,
        );
    }
    pub fn dismiss_part_picker(&mut self, id: u64, cx: &mut Context<Self>) {
        if self
            .builtins
            .part_pick
            .as_ref()
            .is_some_and(|pending| pending.request_id == id)
        {
            self.part_picked("", cx);
        }
    }
    pub fn part_picked(&mut self, key: &str, cx: &mut Context<Self>) {
        self.part_hovered("", cx);
        if let Some(pending) = self.builtins.part_pick.take() {
            let value = if key.is_empty() {
                Value::Null
            } else {
                json!(key)
            };
            pending.runtime.platform_reply(pending.request_id, Ok(value));
        }
    }
    pub fn part_filter(&mut self, action: &str) {
        let Some(state) = self.builtins.part_pick.as_mut() else {
            return;
        };
        match action {
            "tree" => state.view = PartMenuView::Tree,
            "material" => state.view = PartMenuView::ByMaterial,
            "modified" => state.view = PartMenuView::Modified,
            "raw" => state.show_raw = !state.show_raw,
            _ => return,
        }
        let choices = build_part_choices(state);
        let dismiss = Some(format!("dismissPartPicker:{}", state.request_id));
        self.host.borrow_mut().update_menu(choices, None, dismiss);
    }
    pub fn part_hovered(&mut self, spec: &str, cx: &mut Context<Self>) {
        let target = if spec.is_empty() {
            None
        } else {
            spec.split_once(':')
                .filter(|(l, k)| !l.is_empty() && !k.is_empty())
                .map(|(l, k)| (l.to_owned(), k.to_owned()))
        };
        let assets = target.as_ref().map(|_| -> Arc<dyn pm_scene3d::geometry::AssetGeometry> {
            Arc::new(pm_scene3d::geometry::FileAssets::new(
                self.media.originals.clone().into_iter().collect(),
            ))
        });
        let time = self.time();
        if let Some(gizmos) = self.builtins.gizmos.clone() {
            gizmos.update(cx, |g, cx| g.set_hovered_part(target, assets, time, cx));
        }
    }
    fn part_pick_mode(&mut self, layer: String, cx: &mut Context<Self>) {
        if let Some(gizmos) = self.builtins.gizmos.clone() {
            let active = gizmos.update(cx, |g, cx| g.toggle_part_pick(layer, cx));
            self.note(
                if active {
                    "Pick Model Part — Click a part in the 3D viewport (Esc to cancel)".into()
                } else {
                    String::new()
                },
                cx,
            );
        }
    }
    /// Blender-inspired Shift+A 3D Add menu: searchable categorized choices for
    /// meshes, Blender-style lights, 3D null/empty, camera, light presets,
    /// environments, and nature.
    pub(crate) fn open_studio_add_menu(&mut self) {
        let choices = studio_add_choices();
        let anchor = self.host.borrow().viewer_rect.get().map(|r| {
            let width = 320f32.min(r.w.max(200.));
            pm_shell::layout::Rect {
                x: r.x + (r.w - width) / 2.,
                y: r.y + (r.h * 0.12).min(56.),
                w: width,
                h: 0.,
            }
        });
        self.host.borrow_mut().open_add_menu(choices, anchor);
    }
    /// The Agent panel's pop-up menus (threads, model, access, slash): the
    /// field menu under the control that asked, standing above the popover
    /// when the panel is shown there.
    fn agent_menu(
        &mut self,
        runtime: &Arc<Builtins>,
        request: &pm_builtins::PlatformRequest,
        cx: &mut Context<Self>,
    ) {
        use pm_shell::transient::ComposerPicker;
        let picker = ComposerPicker::named(request.input["picker"].as_str());
        let search = picker.map(|kind| {
            matches!(kind, ComposerPicker::Model | ComposerPicker::Threads)
                && request.input["search"] == true
        });
        let options = if request.input["typed"] == "names" {
            self.published
                .as_ref()
                .map(|p| project_names(p, &self.asset_names()))
                .unwrap_or_default()
                .into_iter()
                .map(|(category, name)| json!({"label":name,"value":name,"category":category}))
                .collect()
        } else {
            request.input["options"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        };
        let anchor = request.input["anchor"].as_u64().and_then(|id| {
            let view = self.builtins.views.get(&request.panel)?;
            // A menu asked for by typing stands on the composer's card.
            let b = if request.input["typed"].is_string() {
                view.read(cx).semantic_bounds("agent-composer")?
            } else {
                view.read(cx).anchor_bounds(id)?
            };
            Some(pm_shell::layout::Rect {
                x: f32::from(b.origin.x),
                y: f32::from(b.origin.y),
                w: f32::from(b.size.width),
                h: f32::from(b.size.height),
            })
        });
        let owner = self.agent_popover_window(cx);
        // The composer pill's two menus (the model picker and the reasoning
        // menu) are their own popovers (PM-727), answered as the menus are:
        // the chosen row's value.
        if request.input["picker"] == "chooser" {
            let spec = pm_shell::ChooserSpec::from_request(&request.input);
            let values: Vec<(Value, Option<Value>)> =
                options.iter().map(|o| (o["value"].clone(), None)).collect();
            let dismiss = Some(format!("dismissAgentPicker:{}", request.id));
            if request.input["refresh"] == true {
                if let Some((owner, _, current, None)) = &mut self.builtins.agent_pick
                    && Arc::ptr_eq(owner, runtime)
                    && self.host.borrow_mut().update_chooser(spec, None)
                {
                    *current = values;
                }
                runtime.platform_reply(request.id, Ok(Value::Null));
                return;
            }
            if let Some((previous, id, _, _)) = self.builtins.agent_pick.take() {
                previous.platform_reply(id, Ok(Value::Null));
            }
            let mut host = self.host.borrow_mut();
            let shown = if request.input["update"] == true {
                host.update_chooser(spec, dismiss)
            } else if let Some(anchor) = anchor {
                host.open_chooser(owner, anchor, spec, dismiss);
                true
            } else {
                false
            };
            drop(host);
            if shown {
                self.builtins.agent_pick = Some((runtime.clone(), request.id, values, None));
                self.builtins.agent_typed = None;
            } else {
                runtime.platform_reply(request.id, Ok(Value::Null));
            }
            return;
        }
        let choices = options
            .iter()
            .enumerate()
            .map(|(i, o)| {
                let mut c = pm_shell::transient::Choice::new(
                    o["label"].as_str().unwrap_or_default(),
                    format!("agentPick:{i}"),
                );
                if picker == Some(ComposerPicker::Model)
                    && let Some(provider) = o["provider"].as_str()
                {
                    c = c.for_provider(provider);
                }
                if let Some(category) = o["category"].as_str() {
                    c = c.within(category);
                }
                if let Some(detail) = o["detail"].as_str() {
                    c = c.detail(detail);
                }
                if let Some(on) = o["checked"].as_bool() {
                    c = c.checked(on);
                }
                if let Some(icon) = o["icon"].as_str() {
                    c.menu_icon = match icon {
                        "plus" => Some("plus"),
                        _ => None,
                    };
                }
                if o["separatorAfter"] == true {
                    c = c.separator_after();
                }
                if o["deleteValue"].is_string() {
                    c = c.with_delete(format!("agentPickDelete:{i}"));
                }
                c.informational = o["informational"] == true;
                c.is_default = o["default"] == true;
                // A provider row keeps the menu open: its models follow.
                c.stays(o["stays"] == true)
            })
            .collect();
        let values: Vec<(Value, Option<Value>)> = options
            .iter()
            .map(|o| {
                let delete = o["deleteValue"].as_str().map(|s| Value::String(s.to_owned()));
                (o["value"].clone(), delete)
            })
            .collect();
        if request.input["refresh"] == true {
            // An account update can arrive while the user is choosing. Keep
            // the existing reply id, and update its row indices along with the menu.
            if let Some((owner, _, current, Some(ComposerPicker::Model))) = &mut self.builtins.agent_pick
                && Arc::ptr_eq(owner, runtime)
                && self.host.borrow_mut().update_menu(choices, search, None)
            {
                *current = values;
            }
            runtime.platform_reply(request.id, Ok(Value::Null));
            return;
        }
        if let Some((previous, id, _, _)) = self.builtins.agent_pick.take() {
            previous.platform_reply(id, Ok(Value::Null));
        }
        // The rows of a menu still open after a row that stays was chosen:
        // they replace the open menu's in place, no closing and reopening.
        let dismiss = Some(format!("dismissAgentPicker:{}", request.id));
        if request.input["update"] == true {
            if self.host.borrow_mut().update_menu(choices, search, dismiss) {
                self.builtins.agent_pick = Some((runtime.clone(), request.id, values, picker));
            } else {
                runtime.platform_reply(request.id, Ok(Value::Null));
            }
            return;
        }
        // Composer menus are never displayed without a measured trigger.
        if picker.is_some() && anchor.is_none() {
            runtime.platform_reply(request.id, Ok(Value::Null));
            return;
        }
        self.builtins.agent_pick = Some((runtime.clone(), request.id, values, picker));
        self.builtins.agent_typed =
            request.input["typed"].is_string().then(|| request.panel.clone());
        let other_triggers = request.input["anchor"]
            .as_u64()
            .and_then(|id| {
                let view = self.builtins.views.get(&request.panel)?;
                Some(view.read(cx).other_menu_triggers(id))
            })
            .unwrap_or_default();
        let mut host = self.host.borrow_mut();
        if picker == Some(ComposerPicker::Model) {
            host.set_model_picker_profile(&self.profile);
        }
        let placeholder = request.input["placeholder"].as_str().unwrap_or("Search");
        if self.builtins.agent_typed.is_some() {
            host.open_typed_menu(owner, choices, anchor, dismiss, placeholder);
            return;
        }
        host.open_menu(
            owner,
            choices,
            anchor,
            other_triggers,
            None,
            dismiss,
            placeholder,
            picker.zip(search),
        );
    }
    /// The Agent popover's own window, while the panel is shown there (not
    /// docked): what its menus and questions stand on, so answering them
    /// leaves the popover open (a sheet on the editor took key from it).
    fn agent_popover_window(&self, cx: &mut App) -> Option<pm_shell::OsWindow> {
        (!self.builtins.agent_docked)
            .then(|| self.builtins.windows.get("agent").copied())
            .flatten()
            .and_then(|w| w.update(cx, |_, w, _| pm_shell::os_window(w)).ok())
            .flatten()
    }
    /// Ignore a dismissal that belonged to a picker the caller replaced.
    pub fn dismiss_agent_picker(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.builtins.agent_pick.as_ref().is_some_and(|pending| pending.1 == id) {
            self.agent_picked("", cx);
        }
    }
    pub fn dismiss_font_picker(&mut self, id: u64) {
        if self.builtins.font_pick.as_ref().is_some_and(|pending| pending.1 == id) {
            self.font_picked("");
        }
    }
    /// The Agent menu's answer: a row's value, or none when it closed unchosen.
    pub fn agent_picked(&mut self, index: &str, cx: &mut Context<Self>) {
        if let Some((runtime, id, values, _)) = self.builtins.agent_pick.take() {
            let value = index
                .parse::<usize>()
                .ok()
                .and_then(|i| values.get(i).map(|(v, _)| v.clone()))
                .unwrap_or(Value::Null);
            runtime.platform_reply(id, Ok(value));
            if let Some(panel) = self.builtins.agent_typed.take()
                && let Some(view) = self.builtins.views.get(&panel)
            {
                view.update(cx, |v, cx| v.focus_when_ready("agent-composer-text", cx));
            }
        }
    }
    /// The Agent menu's trailing delete button answer: the row's `deleteValue`.
    pub fn agent_picked_delete(&mut self, index: &str) {
        if let Some((runtime, id, values, _)) = self.builtins.agent_pick.take() {
            let value = index
                .parse::<usize>()
                .ok()
                .and_then(|i| values.get(i).and_then(|(_, delete)| delete.clone()))
                .unwrap_or(Value::Null);
            runtime.platform_reply(id, Ok(value));
        }
    }
    /// The font picker's answer: a family, or none when it closed unchosen.
    pub fn font_picked(&mut self, family: &str) {
        if let Some((runtime, id)) = self.builtins.font_pick.take() {
            let value = if family.is_empty() {
                Value::Null
            } else {
                json!(family)
            };
            runtime.platform_reply(id, Ok(value));
        }
    }
    pub fn update_builtins(&mut self, cx: &mut Context<Self>) {
        self.update_builtins_scoped(true, cx);
    }

    pub(crate) fn update_view_builtins(&mut self, cx: &mut Context<Self>) {
        self.update_builtins_scoped(false, cx);
    }

    fn update_builtins_scoped(&mut self, full: bool, cx: &mut Context<Self>) {
        let gesture = self.gesture_open();
        let full = full
            || self.builtins.runtime.is_none()
            || self.builtins.show_missing
            || self.builtins.deferral.owed(gesture);
        if full {
            self.sync_keymap();
            if crate::first_run::take_workspace_request() {
                self.host.borrow().send_command("firstRunWorkspace", vec![]);
            }
            if crate::first_run_request::request_waits() && !self.interface_after_open {
                self.host.borrow().send_command("firstRunInterface", vec![]);
            }
        }
        // Background restored tabs wait for the front tab's first frame.
        if self.restore_waiting() {
            return;
        }
        if full {
            self.start_builtins(cx);
            self.probe_builtin_media(cx);
            // Extension panels may draw the project's media where no Project
            // grid asks for it: make the pictures for them too.
            if !self.extensions.surfaces.is_empty() || !self.extensions.panel_replacements.is_empty() {
                self.thumbs.on = true;
            }
            self.want_thumbnails(cx);
            // First startup reconciles synchronously; subsequent publishes check
            // `mod-extensions.json` off the main thread to avoid per-edit stat().
            if self.extensions.mod_seen.is_none() {
                self.reconcile_interface(cx);
            }
        }
        if self.builtins.updating {
            self.builtins.again = Some(full || self.builtins.again == Some(true));
            return;
        }
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        let mod_check = full.then(|| {
            self.extensions
                .mod_seen
                .as_ref()
                .map(|(_, seen)| (self.profile.join("mod-extensions.json"), *seen))
        }).flatten();
        let (facts, io) = self.facts_deferred(cx);
        let media = full.then(|| (self.media.originals.clone(), self.rendition_runtime(cx)));
        let show_missing = std::mem::take(&mut self.builtins.show_missing);
        // During a drag or scrub only the panels on screen that show the
        // edited layers publish; the others wait for its end (N2).
        let selected = follows_selection(self.published.as_deref());
        let scope = self.builtins.deferral.scope(gesture, &self.builtins.shown);
        if matches!(scope, crate::gesture_publish::Scope::Live(_)) {
            self.watch_gesture_end(cx);
        }
        self.builtins.updating = true;
        let check = runtime.clone();
        cx.spawn(async move |this, cx| {
            let (tickets, mod_changed) = cx
                .background_executor()
                .spawn(async move {
                    let mod_changed = mod_check.is_some_and(|(path, seen)| {
                        let stamp = std::fs::metadata(path).and_then(|m| m.modified()).ok();
                        stamp != seen
                    });
                    let mut facts = facts;
                    io.resolve(&mut facts);
                    runtime.update_facts(facts);
                    if let Some((originals, observed)) = media {
                        runtime.update_media(originals, observed);
                    }
                    if show_missing {
                        runtime.show_missing_media();
                    }
                    let tickets = match scope {
                        crate::gesture_publish::Scope::All if full => runtime.publish(),
                        crate::gesture_publish::Scope::All => {
                            runtime.publish_live(|id| follows_view(id, selected)).0
                        }
                        crate::gesture_publish::Scope::Live(live) => {
                            runtime
                                .publish_live(|id| {
                                    live.contains(id) && (full || follows_view(id, selected))
                                })
                                .0
                        }
                    };
                    (tickets, mod_changed)
                })
                .await;
            if mod_changed {
                let _ = this.update(cx, |v, cx| v.reconcile_interface(cx));
            }
            let mut tickets = tickets;
            if full {
                // Drain timeline first so shortcuts and disclosures unblock
                // the timeline outline before Inspector finishes evaluating.
                tickets.sort_by_key(|(id, _)| match id.as_str() {
                    "timeline" => 0,
                    "inspector" => 1,
                    "viewer" => 2,
                    _ => 3,
                });
            } else {
                // On transport/view updates, drain timeline and viewer first so
                // Play/Pause button icons update immediately without waiting
                // behind Inspector's V8 evaluation.
                tickets.sort_by_key(|(id, _)| match id.as_str() {
                    "timeline" => 0,
                    "viewer" => 1,
                    "inspector" => 2,
                    _ => 3,
                });
            }
            for (id, ticket) in tickets {
                let result = match ticket {
                    Ok(ticket) => ticket.await.map(|_| ()),
                    Err(e) => Err(e),
                };
                if let Err(error) = result
                    && error != pm_runtime_v8::Error::Superseded
                {
                    eprintln!("Panel {id} update: {error}");
                }
                let _ = this.update(cx, |v, cx| {
                    if v.builtins
                        .runtime
                        .as_ref()
                        .is_some_and(|r| Arc::ptr_eq(r, &check))
                    {
                        v.drain_builtins(cx);
                    }
                });
            }
            let _ = this.update(cx, |v, cx| {
                if !v
                    .builtins
                    .runtime
                    .as_ref()
                    .is_some_and(|r| Arc::ptr_eq(r, &check))
                {
                    return;
                }
                v.builtins.updating = false;
                v.drain_builtins(cx);
                // A gesture that ended while this ran: the panels that waited
                // publish now, whether or not its end brought a publication.
                let owed = v.builtins.deferral.owed(v.gesture_open());
                let queued = v.builtins.again.take();
                if owed || queued.is_some() {
                    v.update_builtins_scoped(owed || queued == Some(true), cx);
                }
            });
        })
        .detach();
    }
    /// A drag or scrub holds an edit open (`crate::gesture_publish`).
    fn gesture_open(&self) -> bool {
        crate::gesture_publish::gesture_open(
            self.published.as_ref().is_some_and(|p| p.entry.is_some()),
            crate::gesture_publish::pointer_held,
        )
    }
    /// Panels waited during a gesture. A release publishes its commit (or
    /// cancel), and that publication settles them; this watch only covers a
    /// release that brings none (an edit left open): two ticks after the
    /// button came up, every realm publishes. Two, so it never races the
    /// commit's own publication into a second full publish.
    fn watch_gesture_end(&mut self, cx: &mut Context<Self>) {
        if self.builtins.deferral.watching {
            return;
        }
        self.builtins.deferral.watching = true;
        cx.spawn(async move |this, cx| {
            let mut released = 0;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(8))
                    .await;
                let Ok(done) = this.update(cx, |v, cx| {
                    if !v.builtins.deferral.deferred() {
                        return true;
                    }
                    if v.gesture_open() {
                        released = 0;
                        return false;
                    }
                    released += 1;
                    if released >= 2 && !v.builtins.updating {
                        v.update_builtins(cx);
                    }
                    !v.builtins.deferral.deferred()
                }) else {
                    return;
                };
                if done {
                    break;
                }
            }
            let _ = this.update(cx, |v, _| v.builtins.deferral.watching = false);
        })
        .detach();
    }
    /// Closed built-in panels park (their isolates leave the cage account);
    /// reopened ones start again, the view keeping its tree until the new
    /// generation publishes. Parking waits for the isolate, off the main thread.
    pub fn sync_parking(&mut self, open: &[&str], cx: &mut Context<Self>) {
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        self.builtins.open = open.iter().map(|id| (*id).to_owned()).collect();
        for panel in BUILTIN_PANELS.iter().filter(|p| p.parks) {
            let id = panel.id.as_str();
            if self.builtins.recovery_in_progress_or_failed(id) {
                continue;
            }
            let shown = if id == "agent" {
                self.builtins.agent_shown
                    || open.contains(&id)
                    || self.builtins.opening_windows.contains(id)
                    || self
                        .builtins
                        .windows
                        .get(id)
                        .is_some_and(|w| w.update(cx, |_, _, _| ()).is_ok())
            } else if panel.window {
                self.builtins.opening_windows.contains(id)
                    || self.builtins.windows.get(id).is_some_and(|w| window_stands(w, cx))
            } else {
                open.contains(&id)
            };
            // show_builtin mounts Settings and waits for its page before
            // opening the drawn window. Don't race it for the mount ticket.
            if cfg!(not(target_os = "macos")) && id == "settings"
                && self.builtins.opening_windows.contains(id)
            {
                continue;
            }
            if shown && runtime.is_parked(id) {
                self.unpark(id, cx);
            } else if !shown
                && self.builtins.ready.contains(id)
                && !runtime.is_parked(id)
                && self.builtins.parking.insert(id.to_owned())
            {
                self.builtins.ready.remove(id);
                self.builtins.keep_surface(id);
                let (runtime, panel) = (runtime.clone(), id.to_owned());
                cx.spawn(async move |this, cx| {
                    let parked = {
                        let runtime = runtime.clone();
                        let panel = panel.clone();
                        cx.background_executor()
                            .spawn(async move { runtime.park(&panel) })
                            .await
                    };
                    let _ = this.update(cx, |v, cx| {
                        if !v.builtins.owns_runtime(&runtime) {
                            return;
                        }
                        v.builtins.parking.remove(&panel);
                        if !parked {
                            v.builtins.ready.insert(panel.clone());
                        } else if v.builtins.open.contains(&panel) {
                            // Opened again while it was going.
                            v.unpark(&panel, cx);
                        }
                    });
                })
                .detach();
            }
        }
    }
    fn unpark(&mut self, panel: &str, cx: &mut Context<Self>) {
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        if !self.builtins.unparking.insert(panel.to_owned()) {
            return;
        }
        let id = panel.to_owned();
        cx.spawn(async move |this, cx| {
            // Spawning a V8 isolate for a reopened panel is worker work: keep
            // it off the main thread just like `park`.
            let ticket = {
                let runtime = runtime.clone();
                let panel = id.clone();
                cx.background_executor()
                    .spawn(async move { runtime.unpark(&panel) })
                    .await
            };
            let Some(ticket) = ticket else {
                let _ = this.update(cx, |v, _| {
                    if v.builtins.owns_runtime(&runtime) {
                        v.builtins.unparking.remove(&id);
                    }
                });
                return;
            };
            let result = match ticket {
                Ok(ticket) => ticket.await.map(|evaluation| evaluation.generation.number),
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |v, cx| {
                if !v.builtins.owns_runtime(&runtime) {
                    return;
                }
                v.builtins.unparking.remove(&id);
                match result {
                    Ok(generation) => v.builtin_did_mount(&runtime, id, generation, cx),
                    Err(error) => {
                        v.drain_builtins(cx);
                        // Its one start is used up and nothing else starts
                        // it: again, then the Reload button. A built-in an
                        // extension stands in for was stopped on purpose.
                        if !v.builtins.recovery_in_progress_or_failed(&id)
                            && !v.extensions.panel_replacements.contains_key(&id)
                        {
                            v.recover_builtin(&runtime, id, error, cx);
                        }
                        cx.notify();
                        return;
                    }
                }
                v.drain_builtins(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn builtin_did_mount(
        &mut self,
        runtime: &Builtins,
        id: String,
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        if self.builtins.recovery_in_progress_or_failed(&id) {
            return;
        }
        self.builtins.generations.insert(id.clone(), generation);
        // Restore the open popover/sheet after a project change or a memory
        // restart, including the Settings page that was showing.
        let live = self.builtins.windows.get(&id).is_some_and(|handle| window_stands(handle, cx));
        if live {
            let _ = match self.builtins.settings_history.current() {
                Some(page) if id == "settings" => runtime.show_section(&id, &page),
                _ => runtime.show(&id),
            };
        }
        self.builtins.ready.insert(id);
    }

    fn recover_builtin(
        &mut self,
        runtime: &Arc<Builtins>,
        id: String,
        error: pm_runtime_v8::Error,
        cx: &mut Context<Self>,
    ) {
        if self.builtins.parking.contains(&id) {
            // The owner has already been asked to retire. Opening the panel
            // again will mount a fresh realm.
            return;
        }
        self.builtins.forget_surface(&id);
        if pm_builtins::SCREENS.contains(&id.as_str()) {
            self.errors.borrow_mut().push("Extension", &format!("{id} screen stopped: {error}"));
        }
        let state = MemoryRecovery::after_failure(self.builtins.memory_recovery.get(&id).copied(), &error);
        self.set_panel_recovery(&id, state, cx);
        if state == MemoryRecovery::Restarting {
            eprintln!("Panel {id} restarting after {error}");
            self.restart_builtin(runtime.clone(), id, cx);
        } else {
            self.message = format!("{} — Reload", panel_recovery_message(&id, state));
        }
        cx.notify();
    }

    fn restart_builtin(&mut self, runtime: Arc<Builtins>, id: String, cx: &mut Context<Self>) {
        let check = runtime.clone();
        cx.spawn(async move |this, cx| {
            let ticket = cx
                .background_executor()
                .spawn({
                    let id = id.clone();
                    async move { runtime.restart(&id) }
                })
                .await;
            let result = match ticket {
                Ok(ticket) => ticket.await.map(|evaluation| evaluation.generation.number),
                Err(error) => Err(error),
            };
            let _ = this.update(cx, |v, cx| {
                if !v.builtins.owns_runtime(&check)
                    || v.builtins.memory_recovery.get(&id) != Some(&MemoryRecovery::Restarting)
                {
                    return;
                }
                match result {
                    Ok(generation) => {
                        v.set_panel_recovery(&id, MemoryRecovery::Restarted, cx);
                        v.builtin_did_mount(&check, id, generation, cx);
                    }
                    Err(error) if error.is_memory() => {}
                    Err(pm_runtime_v8::Error::StaleGeneration) => {
                        // A user fork took over while the old realm was leaving.
                        v.builtins.memory_recovery.remove(&id);
                    }
                    Err(error) => {
                        eprintln!("Panel {id} could not reload: {error}");
                        let state = MemoryRecovery::NotStarted;
                        v.message = format!("{} — Reload", panel_recovery_message(&id, state));
                        v.set_panel_recovery(&id, state, cx);
                    }
                }
                v.drain_builtins(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn set_panel_recovery(&mut self, id: &str, state: MemoryRecovery, cx: &mut Context<Self>) {
        self.builtins.memory_recovery.insert(id.to_owned(), state);
        if id == "settings" && self.builtins.settings_form.is_some() {
            self.mount_settings_form(cx);
        }
        if id == "export" {
            self.leave_export_form(cx);
        }
    }

    pub(crate) fn reload_builtin(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        let Some(state) = self.builtins.memory_recovery.get(id).copied().filter(|s| s.stopped()) else {
            return;
        };
        self.set_panel_recovery(id, MemoryRecovery::Restarting, cx);
        if self.message == format!("{} — Reload", panel_recovery_message(id, state)) {
            self.message.clear();
        }
        self.restart_builtin(runtime, id.to_owned(), cx);
        cx.notify();
    }

    /// The tokens a panel draws with: the editor's, or in a window of its own
    /// (Export) the ones every other window has. The Agent popover is the
    /// editor's.
    pub(crate) fn surface_tokens(&self, id: &str) -> pm_design::Tokens {
        let host = self.host.borrow();
        let windowed = id != "agent"
            && (self.builtins.windows.contains_key(id) || self.builtins.opening_windows.contains(id));
        if id == "export" {
            // One ground with the form its settings are in, as Settings has.
            let mut t = crate::settings_window::base_tokens(&host.tokens);
            t.colors.panel = if cfg!(target_os = "macos") {
                pm_shell::settings_window::page_colour(t.scheme)
            } else {
                // Every sheet's.
                t.colors.panel_secondary
            };
            return t;
        }
        if windowed { pm_shell::theme::window_tokens(&host.tokens) } else { host.tokens.clone() }
    }

    fn memory_status_panel(&self, id: &str, state: MemoryRecovery, cx: &mut Context<Self>) -> AnyElement {
        let t = self.host.borrow().tokens.clone();
        let panel = id.to_owned();
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .p(px(t.space.sm))
            .bg(pm_shell::kit::ink(t.colors.panel, 1.))
            .text_color(pm_shell::kit::ink(t.colors.text, 1.))
            .child(panel_recovery_message(id, state))
            .when(state.stopped(), |body| {
                body.child(
                    div()
                        .id(SharedString::from(format!("reload-{id}")))
                        .px(px(12.))
                        .py(px(4.))
                        .rounded(px(t.metrics.control_radius))
                        .bg(pm_shell::kit::ink(t.colors.raised, 1.))
                        .role(Role::Button)
                        .tab_index(0)
                        .aria_label("Reload")
                        .child("Reload")
                        .on_click(cx.listener(move |v, _, _, cx| v.reload_builtin(&panel, cx))),
                )
            })
            .into_any_element()
    }

    pub(crate) fn drain_builtins(&mut self, cx: &mut Context<Self>) {
        self.refresh_native_effects();
        // Settings › General › Open Projects In may have changed.
        crate::tabs::follow(&self.kernel, cx);
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        // An extension's `timeline.chrome` publishes nothing: its beat grid
        // reaches the timeline from here.
        if let Some(timeline) = &self.builtins.timeline {
            timeline.update(cx, |t, cx| t.follow_chrome(cx));
        }
        for (id, error) in runtime.take_panel_memory_failures() {
            if id == "toolbar" {
                self.report_toolbar_runtime_error(&error.to_string());
            }
            self.recover_builtin(&runtime, id, error, cx);
        }
        // The Export sheet's checks finished on their worker: its new state
        // is published, then drained as any other publication.
        // So did a speech model download or clone: an open Settings shows it.
        for ticket in [
            runtime.publish_finished_checks(),
            runtime.publish_speech_changes(),
        ]
        .into_iter()
        .flatten()
        .chain(runtime.publish_part_groups())
        .flatten()
        {
            cx.spawn(async move |this, cx| {
                let _ = ticket.await;
                let _ = this.update(cx, |v, cx| v.drain_builtins(cx));
            })
            .detach();
        }
        let plans = self.builtins.live_panel_header_plans();
        let mut mounted = self.builtins.header_plans != plans;
        self.builtins.header_plans = plans;
        let mut effect_controls_changed=false;
        for id in runtime.take_cleared_overlays() {
            if let Some(overlays) = &self.builtins.overlays {
                overlays.update(cx, |o, cx| o.clear(&id, cx));
            }
        }
        for id in runtime.take_cleared_slots() {
            let removed = self.builtins.slots.remove(&id).is_some()
                | self.builtins.pending_slots.remove(&id).is_some();
            mounted |= removed;
        }
        for p in runtime.take_publications() {
            if p.panel
                .split_once(pm_builtins::SLOT_PREFIX)
                .is_some_and(|(owner, slot)| {
                    !pm_builtins::is_valid_slot(slot) || pm_builtins::is_protected_surface(owner)
                })
                || (pm_builtins::is_protected_surface(&p.panel)
                    && (p.panel != "settings"
                        || !runtime.is_panel_generation("settings", p.generation)))
            {
                continue;
            }
            if self.builtins.memory_recovery.get(&p.panel).is_some_and(|s| s.stopped()) {
                continue;
            }
            effect_controls_changed |= matches!(p.panel.as_str(),"layer-effects"|"inspector");
            if p.panel == "timeline" && runtime.is_panel_generation("timeline", p.generation) {
                let meta = timeline_style_metadata(&p.surface);
                let styles = pm_panel_timeline::render::read_clip_styles(&meta["clipStyles"]);
                let timecode = pm_panel_timeline::render::TimecodeStyle::read(&meta["timecodeStyle"]);
                let scope = meta["document"].as_str().and_then(|s| s.parse::<u64>().ok())
                    .map(|doc| (doc, meta["composition"].as_str().map(str::to_owned)));
                if *self.builtins.clip_styles != styles || self.builtins.timeline_style_scope != scope {
                    self.builtins.clip_styles = Arc::new(styles);
                    self.builtins.timeline_style_scope = scope;
                    if let Some(timeline) = &self.builtins.timeline {
                        let styles = self.builtins.clip_styles.clone();
                        let scope = self.builtins.timeline_style_scope.clone();
                        timeline.update(cx, |t, cx| t.set_clip_styles(styles, scope, cx));
                    }
                }
                if self.builtins.timecode_style != timecode {
                    self.builtins.timecode_style = timecode;
                    if let Some(wake) = &self.playback_wake { let _ = wake.try_send(()); }
                }
            }
            if p.panel.ends_with(pm_builtins::VIEWER_OVERLAY) {
                if let Some(overlays) = &self.builtins.overlays {
                    let runtime = runtime.clone();
                    overlays.update(cx, |o, cx| o.publish(runtime, p, cx));
                }
                continue;
            }
            if p.panel.contains(pm_builtins::SLOT_PREFIX) {
                if let Some(view) = self.builtins.slots.get(&p.panel) {
                    view.update(cx, |v, cx| v.publish(p, cx));
                } else {
                    self.builtins.pending_slots.insert(p.panel.clone(), p);
                    mounted = true;
                }
                continue;
            }
            if p.panel == "status-bar" || pm_builtins::SCREENS.contains(&p.panel.as_str()) {
                // A new fork generation must replace the old view atomically;
                // it may be hidden behind the native fallback while compiling.
                if self.builtins.views.get(&p.panel)
                    .is_none_or(|v| v.read(cx).publication.generation != p.generation)
                {
                    self.builtins.pending.insert(p.panel.clone(), p);
                    mounted = true;
                    continue;
                }
                // An empty publication can take the shell back to native chrome.
                mounted = true;
            }
            if p.panel == "settings"
                && self.builtins.settings_form.is_some()
                && !self.builtins.recovery_in_progress_or_failed("settings")
            {
                self.publish_settings_form(p, cx);
                continue;
            }
            if p.panel == "export" {
                self.publish_export_form(&p, cx);
            }
            if let Some(view) = self.builtins.views.get(&p.panel) {
                view.update(cx, |v, cx| v.publish(p, cx));
            } else {
                // The drawn Settings window consumes its pending page on
                // open. There is nothing for the editor to draw for it.
                mounted |= cfg!(target_os = "macos") || p.panel != "settings";
                self.builtins.pending.insert(p.panel.clone(), p);
            }
        }
        // Effect selection/disclosure is panel UI state, not a document edit.
        if effect_controls_changed && let Some(gizmos)=&self.builtins.gizmos {
            gizmos.update(cx,|g,cx|g.refresh(cx));
        }
        for error in runtime.take_errors() {
            if error.split_once(':').is_some_and(|(id, _)| pm_builtins::SCREENS.contains(&id)) {
                self.errors.borrow_mut().push("Extension", &error);
                mounted = true;
            }
            if error.starts_with("panel-header:") {
                mounted = true;
                let source = self.extensions.forks.iter()
                    .find(|(_, (panel, _))| panel == "panel-header")
                    .map_or("panel-header", |(id, _)| id.as_str());
                self.errors.borrow_mut().push("Extension", &format!("{source}: {error}"));
            }
            if error.starts_with("status-bar:") {
                mounted = true;
                let source = self.extensions.forks.iter()
                    .find(|(_, (panel, _))| panel == "status-bar")
                    .map_or("status-bar", |(id, _)| id.as_str());
                self.errors.borrow_mut().push("Extension", &format!("{source}: {error}"));
            }
            if error.starts_with("toolbar:") {
                self.report_toolbar_runtime_error(&error);
            }
            eprintln!("v4: {error}");
        }
        let (progress, additional_runs) = self.sync_agent_launcher(cx);
        // A requested popover is not acknowledged until its window exists.
        let shown = self.builtins.agent_shown || self.builtins.windows.get("agent")
            .is_some_and(|window| cx.windows().contains(window));
        let (working, attention, elapsed, background, unread, failed, stopped) =
            runtime.agent_status_with_notice(shown);
        let was_working = std::mem::replace(&mut self.builtins.agent_working, working);
        let undo_document = self.session.as_ref()
            .and_then(|s| self.kernel.published(&s.project))
            .map(|view| view.snapshot.doc_id);
        let ended = if working || was_working || self.agent_runs_watched() {
            self.agent_runs_seen(runtime.agent_running_runs(), cx)
        } else {
            vec![]
        };
        if was_working && !working {
            self.close_agent_steer(cx);
            if let Some((session, document)) = self.session.as_ref().zip(undo_document) {
                self.mcp.finish_builtin_turn(&session.project, document);
            }
            self.agent_turn_ended(&ended, cx);
        }
        if !working {
            self.builtins.agent_busy = None;
        } else if !was_working {
            self.builtins.agent_busy = Some(crate::platform::Busy::awake("An agent is working"));
            // Its first look finds a job process ready, as later ones do.
            #[cfg(not(test))]
            if let Ok(executable) = std::env::current_exe() {
                cx.background_spawn(async move { pm_engine_service::jobs::keep_ready(&executable) }).detach();
            }
            self.end_changes_pass();
        }
        let undo_available = self.session.as_ref().zip(undo_document)
            .is_some_and(|(session, document)| self.mcp.latest_turn(&session.project, document).is_some());
        self.host
            .borrow_mut()
            .set_agent_status(pm_shell::AgentStatus {
                working,
                attention,
                unread,
                failed,
                stopped,
                elapsed: elapsed.map(|ms| format!("{}:{:02}", ms / 60_000, ms / 1000 % 60)),
                background,
                progress,
                additional_runs,
                paused: self.session.as_ref().is_some_and(|s| self.mcp.is_paused(&s.project)),
                held: self.session.as_ref().is_some_and(|s| self.mcp.is_held(&s.project)),
                undo_document,
                undo_available,
                undo_feedback: None,
            });
        self.sync_v4_commands(&runtime);
        let painters = runtime.painters_revision();
        if painters != self.builtins.painters
            && let Some(timeline) = self.builtins.timeline.clone()
        {
            self.builtins.painters = painters;
            timeline.update(cx, |t, cx| t.repaint_decorations(cx));
        }
        self.sync_v4_themes(&runtime, cx);
        self.sync_v4_chrome(&runtime, cx);
        for request in runtime.take_platform_requests() {
            // Settings.show asks to present the window we are already
            // opening. Install its sidebar and final scroll target together
            // for the first draw, without another trip through the editor.
            #[cfg(not(target_os = "macos"))]
            if request.panel == "settings"
                && self.builtins.opening_windows.contains("settings")
                && runtime.is_panel_generation("settings", request.generation)
            {
                match request.operation.as_str() {
                    "settings.present" | "settings.title" => {}
                    "settings.sidebar" => self.builtins.pending_settings_sidebar = Some(request.input),
                    "settings.scroll" => {
                        if let Some(section) = request.input["section"].as_str() {
                            self.builtins.settings_reveal = Some(section.into());
                        }
                    }
                    _ => {
                        self.builtins.requests.push_back(request);
                        continue;
                    }
                }
                runtime.platform_reply(request.id, Ok(Value::Null));
                continue;
            }
            self.builtins.requests.push_back(request);
        }
        if !self.builtins.requests.is_empty() {
            self.host.borrow().send_command("v4.platform", vec![]);
        }
        // Existing panels notify themselves; only a first mount needs the shell.
        if mounted {
            cx.notify();
        }
    }
    pub(crate) fn mount_settings_form(&mut self, cx: &mut Context<Self>) {
        #[cfg(not(target_os = "macos"))]
        if self.builtins.settings_chrome.is_some()
            && let Some(sidebar) = self.builtins.pending_settings_sidebar.take()
        {
            self.settings_sidebar(&sidebar, cx);
        }
        if self.builtins.recovery_in_progress_or_failed("settings") {
            if let Some(form) = &mut self.builtins.settings_form
                && let Some(&state) = self.builtins.memory_recovery.get("settings")
            {
                form.show_memory_status(
                    &panel_recovery_message("settings", state),
                    state.stopped(),
                    &crate::settings_window::base_tokens(&self.host.borrow().tokens),
                    cx,
                );
            }
            return;
        }
        if let Some(publication) = self.builtins.pending.remove("settings") {
            self.publish_settings_form(publication, cx);
        }
    }

    pub(crate) fn cache_closed_settings_form(&mut self) {
        if let Some(mut form) = self.builtins.settings_form.take()
            && let Some(publication) = form.take_publication()
        {
            self.builtins.pending.insert("settings".into(), publication);
        }
    }

    fn publish_settings_form(&mut self, publication: Publication, cx: &mut Context<Self>) {
        if let Some(form) = self.builtins.settings_form.as_mut() {
            form.publish(
                publication,
                &crate::settings_window::base_tokens(&self.host.borrow().tokens),
                cx,
            );
        }
        #[cfg(target_os = "macos")]
        if let Some(form) = &self.builtins.settings_form {
            form.refresh_panel_previews(self, cx);
        }
        #[cfg(not(target_os = "macos"))]
        if self.builtins.settings_form.is_some() {
            self.refresh_panel_previews(cx);
            self.refresh_settings_window(cx);
        }
    }

    fn native_timeline_body(
        &mut self,
        bounds: pm_shell::layout::Rect,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.extensions.panel_replacements.contains_key("timeline") {
            self.builtins.timeline_place = None;
            return None;
        }
        self.published.as_ref()?.snapshot.root()?;
        let tokens = self.host.borrow().tokens.clone();
        let body = (bounds.h - tokens.metrics.header).max(0.);
        self.builtins.timeline_place = Some((bounds, tokens.metrics.header));
        let panel = div().w_full().h(px(body)).overflow_hidden();
        if self.builtins.natives.outline.set_native_only(true)
            && let Some(timeline) = &self.builtins.timeline
        {
            timeline.update(cx, |t, cx| {
                t.show_pending_scene(cx);
                cx.notify();
            });
        }
        let controls = self.builtins.controls.clone();
        if let Some(timeline) = &self.builtins.timeline {
            timeline.update(cx, |ts, cx| ts.set_control_styles(controls, cx));
        }
        Some(match &self.builtins.timeline {
            Some(timeline) => panel.child(timeline.clone()).into_any_element(),
            None => panel
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(tokens.colors.muted))
                .child("Opening timeline…")
                .into_any_element(),
        })
    }

    pub(crate) fn status_bar_surface(
        &mut self,
        mut state: Value,
        _bounds: pm_shell::layout::Rect,
        workspace_focus: &FocusHandle,
        mut mounts: pm_shell::integration::ChromeMounts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let id = "status-bar";
        let runtime = self.builtins.runtime.clone()?;
        let mount_stamp = json!({
            "leading": state["leadingMount"],
            "trailing": state["trailingMount"],
            "componentState": state["componentState"],
            "slots": state["slots"],
        });
        let forked = runtime.status_bar_is_forked();
        let protected_alert = forked.then(|| state["offline"].as_str())
            .flatten().filter(|text| !text.is_empty()).map(str::to_owned);
        // Recovery remains native even if a fork removes every authored node.
        // The default fork source suppresses its duplicate alert in this case.
        state["protectedOffline"] = json!(protected_alert.is_some());
        let use_native_style = state["nativeStyleOverride"] == true && !forked;
        let rate = state["rate"].is_string().then(|| self.frame_facts.rate_room.clone());
        runtime.update_status_bar(state);
        // Native style overrides retain their exact look in the stock bar.
        // A fork is still drawn; its author sees the resolved native styles.
        if use_native_style {
            return None;
        }
        let generation = *self.builtins.generations.get(id)?;
        if !self.builtins.ready.contains(id) || !runtime.status_bar_healthy(generation) {
            return None;
        }
        let tokens = self.host.borrow().tokens.clone();
        let controls = self.builtins.controls.clone();
        // The shell has already resolved and attached these slot views while
        // collecting the native fallback zones. Their authored placeholders
        // retain the same live entities (and interaction state).
        for slot in ["statusBar.left", "statusBar.center", "statusBar.right"] {
            let views: Vec<_> = self.builtins.slots.iter()
                .filter(|(key, _)| key.split_once(pm_builtins::SLOT_PREFIX)
                    .is_some_and(|(_, name)| name == slot))
                .map(|(_, view)| view.clone())
                .collect();
            if !views.is_empty() {
                let gap = tokens.metrics.gap;
                mounts.insert(slot.into(), Rc::new(move || {
                    div().flex().items_center().gap(px(gap)).min_w(px(0.))
                        .overflow_hidden()
                        .children(views.iter().cloned().map(|view| {
                            div().min_w(px(0.)).overflow_hidden().child(view)
                        })).into_any_element()
                }));
            }
        }
        if let Some(publication) = self.builtins.pending.remove(id)
            && publication.generation == generation
        {
            let natives = self.builtins.natives.clone();
            let view = cx.new(|cx| SurfaceView::new_with_controls(
                runtime.clone(), publication, tokens.clone(), controls.clone(), natives,
                window, cx,
            ));
            self.builtins.views.insert(id.into(), view);
        }
        let view = self.builtins.views.get(id)?.clone();
        let publication = &view.read(cx).publication;
        if publication.generation != generation
            || !publication.surface.nodes().values().any(|node| {
                !node.text.is_empty()
                    || node.props.get("attr").and_then(|attr| attr.get("symbol")).is_some()
                    || node.props.get("id").and_then(Value::as_str).is_some_and(|id| mounts.contains_key(id))
                    || matches!(node.r#type.as_str(), "img" | "path" | "canvas" | "frame" | "button")
            })
        {
            return None;
        }
        view.update(cx, |v, cx| {
            v.attach(window, cx);
            v.bind_chrome_focus("status-workspace", workspace_focus.clone());
            v.set_chrome_mounts(mounts, mount_stamp, cx);
            v.rate_room = rate;
            if *v.tokens() != tokens || v.controls() != &controls {
                v.retheme_with_controls(tokens, controls, cx);
            }
        });
        if let Some(alert) = protected_alert {
            let tokens = self.host.borrow().tokens.clone();
            return Some(div().size_full().flex().items_center()
                .child(div().flex_1().min_w(px(0.)).h_full().overflow_hidden().child(view))
                .child(div().id("protected-status-recovery")
                    .accessibility_id("shell.status.recovery")
                    .role(Role::Button).aria_label(alert.clone()).tab_index(0)
                    .flex_none().h(px(tokens.metrics.hit)).px(px(tokens.metrics.gap))
                    .flex().items_center().rounded(px(tokens.metrics.control_radius))
                    .text_size(px(tokens.typography.minimum)).text_color(rgb(tokens.colors.danger))
                    .hover_style(|s| s.bg(rgb(tokens.colors.hover)))
                    .on_click(cx.listener(|this, _, _, cx| this.show_offline_media(cx)))
                    .child(alert))
                .into_any_element());
        }
        Some(view.into_any_element())
    }

    pub(crate) fn timeline_panel_tokens(&self) -> pm_design::Tokens {
        let mut t = self.host.borrow().tokens.panel("timeline");
        if let Some(p) = &self.published
        {
            // The stored workspace with the extensions' `timeline.chrome`
            // over it: one decode for both.
            let workspace = self.builtins.runtime.as_ref().map(|rt| rt.timeline_published(p.clone()).workspace.clone()).unwrap_or_else(|| p.workspace.clone());
            t = timeline_chrome(t, &workspace);
        }
        {
            let tl = &self.builtins.timeline_chrome;
            if let Some(rh) = tl.row_height {
                t.metrics.track_row = rh.clamp(16.0, 120.0) as f32;
            }
            // Detailed track headers are two lines: their rows have the room.
            if tl.track_headers.as_deref() == Some("detailed") {
                t.metrics.track_row = t.metrics.track_row.max(48.);
            }
            if let Some(cr) = tl.clip_radius {
                t.metrics.clip_radius = cr.clamp(0.0, 24.0) as f32;
            }
            if tl.show_headers == Some(false) {
                t.metrics.layer_column = 0.0;
            } else if let Some(gw) = tl.gutter_width {
                t.metrics.layer_column = gw.clamp(0.0, 640.0) as f32;
            }
            if let Some(ru) = tl.ruler_height {
                t.metrics.ruler = ru.clamp(16.0, 64.0) as f32;
            }
            if let Some(kf) = tl.keyframe_size {
                t.metrics.keyframe = kf.clamp(4.0, 24.0) as f32;
            }
        }
        if self.published.as_ref().is_some_and(|p| self.builtins.timeline_style_scope.as_ref()
                .is_some_and(|(doc, _)| *doc == p.snapshot.doc_id))
            && let Some(size) = self.builtins.timecode_style.size
        {
            t.typography.timecode = size;
            t.metrics.ruler = t.metrics.ruler.max((size * t.typography.dense_leading).ceil());
        }
        t
    }

    /// Workspace edits are not project/selection/time subscription changes.
    /// Refresh the mounted JS projection explicitly and retheme the existing
    /// native slots; neither operation should require replacing the panel.
    pub(crate) fn refresh_live_timeline_chrome(&mut self, cx: &mut Context<Self>) {
        let tokens = self.timeline_panel_tokens();
        if let Some(timeline) = &self.builtins.timeline {
            timeline.update(cx, |t, cx| t.set_tokens(tokens.clone(), cx));
            if let Some(runtime) = &self.builtins.runtime {
                runtime.update_timeline_outline(timeline.read(cx).model(), true);
            }
        }
        let controls = Self::apply_timeline_chrome_to_controls(
            &self.builtins.controls, &self.builtins.timeline_chrome,
        );
        if let Some(view) = self.builtins.views.get("timeline") {
            view.update(cx, |v, cx| {
                if *v.tokens() != tokens || *v.controls() != controls {
                    v.retheme_with_controls(tokens, controls, cx);
                }
            });
        }
        if let Some(wake) = &self.playback_wake {
            let _ = wake.try_send(());
        }
    }

    pub fn builtin_panel(
        &mut self,
        id: &str,
        bounds: pm_shell::layout::Rect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if id == "timeline" && flip::is_on(self) {
            return flip::timeline_panel(self, bounds, window, cx);
        }
        self.own_builtin_panel(id, bounds, window, cx)
    }
    /// The panel as the editor's own edit has it.
    pub(crate) fn own_builtin_panel(
        &mut self,
        id: &str,
        bounds: pm_shell::layout::Rect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if let Some(&state) = self.builtins.memory_recovery.get(id)
            && self.builtins.recovery_in_progress_or_failed(id)
        {
            return Some(self.memory_status_panel(id, state, cx));
        }
        if !self.builtins.ready.contains(id) {
            if id == "timeline" {
                return self.native_timeline_body(bounds, cx);
            }
            return None;
        }
        let Some(runtime) = self.builtins.runtime.clone() else {
            return (id == "timeline")
                .then(|| self.native_timeline_body(bounds, cx))
                .flatten();
        };
        let t = if id == "timeline" {
            self.timeline_panel_tokens()
        } else {
            self.surface_tokens(id).panel(id)
        };
        let controls = if id == "timeline" {
            Self::apply_timeline_chrome_to_controls(
                &self.builtins.controls,
                &self.builtins.timeline_chrome,
            )
        } else {
            self.builtins.controls.clone()
        };
        if let Some(publication) = self.builtins.pending.remove(id) {
            let (tokens, natives) = (t.clone(), self.builtins.natives.clone());
            let outline = natives.outline.clone();
            let controls_for_view = controls.clone();
            let view = cx.new(|cx| {
                SurfaceView::new_with_controls(
                    runtime,
                    publication,
                    tokens,
                    controls_for_view,
                    natives,
                    window,
                    cx,
                )
            });
            // Side panels' bodies scroll (`panel_body`): the panel grows
            // with its content. These panels size to their slot and own their scroll.
            if !matches!(id, "viewer" | "timeline" | "agent" | "outliner") {
                view.update(cx, |v, _| v.grows = true);
            }
            if !BUILTIN_PANELS.iter().any(|panel| panel.id == id) {
                view.update(cx, |v, _| v.inset_body = true);
            }
            if id == "agent" {
                cx.subscribe(&view, |c, _, go: &crate::v4_view::GoTo, cx| {
                    let fps = c.rate.to_f64();
                    if let Some(seconds) = crate::v4_compile::moment_seconds(&go.0, fps) {
                        c.end_cut_preview();
                        c.seek(seconds);
                        c.tick_builtins(cx);
                    }
                })
                .detach();
            }
            if id == "timeline" {
                outline.bind(view.downgrade());
                if let Some(timeline) = &self.builtins.timeline {
                    timeline.update(cx, |_, cx| cx.notify());
                }
                let wake = self.playback_wake.clone();
                view.update(cx, |v, cx| {
                    v.installed = wake;
                    v.sync_outline_window(cx);
                });
            }
            if id == "inspector"
                && let Some(layer) = self.extensions.focus_text.take()
            {
                view.update(cx, |v, cx| v.focus_text(layer, cx));
            }
            self.builtins.views.insert(id.into(), view);
        }
        let Some(view) = self.builtins.views.get(id).cloned() else {
            return if id == "timeline" {
                self.native_timeline_body(bounds, cx)
            } else {
                None
            };
        };
        let build = self
            .agent_panel_builds
            .iter()
            .find(|(_, b)| b.target.as_deref() == Some(id))
            .and_then(|(slot, _)| self.panel_builds.get(slot))
            .or_else(|| self.panel_builds.get(id))
            .cloned();
        // The shell draws no header an extension or override hid; the view's
        // header controls and the timeline clock follow.
        let header_hidden = self.builtins.hidden_panel_headers.contains(id)
            || pm_shell::view::panel_header_hidden(&self.extensions.v4_header_mods, id);
        view.update(cx, |v, cx| {
            v.attach(window, cx);
            if *v.tokens() != t || v.controls() != &controls {
                v.retheme_with_controls(t.clone(), controls.clone(), cx);
            }
            v.set_panel_build(build, cx);
            v.set_header_hidden(header_hidden, window, cx);
        });
        if id == "timeline" {
            // A source fork normally retains the shipped native timeline
            // canvas. Only a replacement that removes that contract opts out
            // of the native playhead, clock, geometry and theme updates.
            if self.extensions.panel_replacements.contains_key("timeline")
                && !timeline_keeps_native_canvas(&view.read(cx).publication.surface)
            {
                self.builtins.timeline_place = None;
            } else {
                let restored = self.builtins.natives.outline.set_native_only(false);
                if let Some(timeline) = self.builtins.timeline.clone() {
                    self.builtins.timeline_tokens = Some(t.clone());
                    let band = column_header_band(&self.builtins.timeline_chrome.to_camel_json());
                    timeline.update(cx, |timeline, cx| {
                        timeline.header_band = band;
                        timeline.set_tokens(t.clone(), cx);
                        timeline.set_clip_styles(self.builtins.clip_styles.clone(),
                            self.builtins.timeline_style_scope.clone(), cx);
                        timeline.set_control_styles(controls.clone(), cx);
                        if restored {
                            timeline.published(cx);
                        }
                    });
                }
                self.builtins.timeline_place = Some((bounds, t.metrics.header));
            }
        }
        if id == "viewer" {
            if self.extensions.panel_replacements.contains_key("viewer") {
                self.builtins.viewer_place = None;
                self.builtins.frame_outline.show(
                    &self.host.borrow(),
                    false,
                    t.colors.separator,
                    t.metrics.border,
                );
            } else {
                self.builtins.viewer_place = Some(bounds);
                self.place_picture(bounds, None, window, cx);
            }
        }
        // The panel that has the whole window draws no header above its body.
        let whole_window = self.host.borrow().window_panel.borrow().as_deref() == Some(id);
        let fixed = matches!(id, "viewer" | "timeline" | "agent" | "outliner");
        let fills = fixed || whole_window || view.read(cx).holds_picture();
        if !fixed && !BUILTIN_PANELS.iter().any(|panel| panel.id == id) {
            view.update(cx, |v, cx| {
                if v.grows == fills || v.inset_body == fills {
                    (v.grows, v.inset_body) = (!fills, !fills);
                    cx.notify();
                }
            });
        }
        let body = if whole_window { bounds.h } else { (bounds.h - t.metrics.header).max(0.) };
        let keep = {
            let view = view.clone();
            let comments = self.builtins.comments.clone().filter(|_| fills);
            canvas(
                |_, _, _| (),
                move |_, _, window, cx| {
                    view.read(cx).keep_native_slots(window, cx);
                    if let Some(comments) = &comments {
                        comments.read(cx).keep_native_slots(cx);
                    }
                },
            )
            .absolute()
            .size_0()
        };
        // These panels lay out to their slot and own their scroll. In Threads,
        // the conversation scrolls while the composer stays in the slot.
        if fills {
            let top_slot = match id {
                "timeline" => self.slot_elements("timeline.toolbar", &t, window, cx),
                "agent" => {
                    let mut slots = if self.builtins.agent_docked {
                        vec![]
                    } else {
                        self.slot_elements("agent.top", &t, window, cx)
                    };
                    slots.extend(self.slot_elements("agent.toolbar", &t, window, cx));
                    slots
                }
                "outliner" => self.slot_elements("outliner.top", &t, window, cx),
                _ => vec![],
            };
            let bottom_slot = match id {
                "timeline" => self.slot_elements("timeline.footer", &t, window, cx),
                "agent" if !self.builtins.agent_docked => self.slot_elements("agent.bottom", &t, window, cx),
                "outliner" => self.slot_elements("outliner.bottom", &t, window, cx),
                _ => vec![],
            };
            return Some(
                div()
                    .relative()
                    .w_full()
                    .h(px(body))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .children(top_slot)
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h(px(0.))
                            .w_full()
                            .overflow_hidden()
                            .child(fixed_body_view(id, &view, !fixed)),
                    )
                    .children(bottom_slot)
                    .child(keep)
                    .into_any_element(),
            );
        }
        // Off the Mac its sheet is a card over the editor, which takes the
        // panel's own height (`sheets::export`).
        if id == "export" && !cfg!(target_os = "macos") {
            let top = self.slot_elements("export.top", &t, window, cx);
            let bottom = self.slot_elements("export.bottom", &t, window, cx);
            let body = div().relative().flex().flex_col().min_h_0().children(top);
            return Some(body.child(view).children(bottom).child(keep).into_any_element());
        }
        let handle = self.builtins.scrolls.entry(id.into()).or_default().clone();
        let thumb = PanelThumb::sync(
            &mut self.builtins.thumbs,
            id,
            &handle,
            (bounds.w, body),
            &t,
            cx,
        );
        view.update(cx, |v, _| {
            v.scrolls_in(&handle);
            v.placed_at(bounds.y);
        });
        // Every panel body is a view of its own and a scroll layer (PM-311):
        // a wheel step inside what it recorded replays it shifted, with no
        // render or layout of the panel; its AppKit controls sit in the
        // body's slot region and move with it (P-SLOT-REGION, PM-696).
        let top_slots = if id == pm_builtins::PROJECT_PANEL {
            self.slot_elements("assets.toolbar", &t, window, cx)
        } else if id == "inspector" {
            self.slot_elements("inspector.top", &t, window, cx)
        } else if id == "export" {
            self.slot_elements("export.top", &t, window, cx)
        } else {
            vec![]
        };
        let bottom_slots = if id == "inspector" {
            self.slot_elements("inspector.bottom", &t, window, cx)
        } else if id == "export" {
            self.slot_elements("export.bottom", &t, window, cx)
        } else {
            vec![]
        };
        // As tall as its content, at least its slot.
        let plain = PanelBody::around(id, &view, &handle, &thumb, body, cx);
        let (leading_slots, trailing_slots) = if id == "inspector" {
            self.inspector_section_slots(&t, &handle, window, cx)
        } else {
            (vec![], vec![])
        };
        let natural = view.read(cx).natural_body_height();
        let panel_body = PanelBody {
            height: if trailing_slots.is_empty() || natural <= 0.5 {
                plain.height
            } else {
                natural
            },
            leading_slots,
            trailing_slots,
            ..plain
        }
        .sync(&mut self.builtins.bodies, id, cx);
        Some(
            div()
                .relative()
                .w_full()
                .h(px(body))
                .flex()
                .flex_col()
                .overflow_hidden()
                .children(top_slots)
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h(px(0.))
                        .w_full()
                        .overflow_hidden()
                        .child(PanelBody::shown(&panel_body)),
                )
                .children(bottom_slots)
                .child(keep)
                .child(thumb)
                .into_any_element(),
        )
    }
}
impl Controller {
    /// Lays the live picture out in `bounds`: the built-in viewer's panel, or
    /// a custom panel's `slot` (`crate::picture_slot`). The stage, fit, zoom
    /// and gizmos all follow this one place.
    pub(crate) fn place_picture(
        &mut self,
        bounds: pm_shell::layout::Rect,
        slot: Option<crate::picture_slot::Look>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = self.host.borrow().tokens.panel("viewer");
        let mut place_changed = self.builtins.gizmo_place.replace(bounds) != Some(bounds);
        let bare = slot.is_some_and(|look| look.bare);
        if std::mem::replace(&mut self.bare_picture, bare) != bare {
            // Off at once; the gizmo's next lines bring them back.
            place_changed = true;
            if bare {
                self.set_gizmos(Vec::new(), None);
            }
        }
        self.follow_guide_look(&t);
        let header = if slot.is_some() { 0. } else { t.metrics.header };
        let body_h = (bounds.h - header).max(1.);
        // With Studio 3D views the main viewer is the first pane.
        let split = if flip::is_on(self) { 1 } else { self.host.borrow().viewer_split.get() };
        let (body_w, body_h) = if split > 1 && slot.is_none() {
            let r = pm_shell::layout::Rect {
                x: 0.,
                y: 0.,
                w: bounds.w,
                h: body_h,
            };
            let first = pm_shell::layout::view_tiles(r, split, t.metrics.border * 2.)[0];
            (first.w, first.h)
        } else {
            (bounds.w, body_h)
        };
        let stage = [body_w as f64, body_h as f64];
        let stage_changed = self.view.stage != stage;
        if stage_changed {
            // The chrome's Fit readout and zoom steps measure this slot.
            self.view.stage = stage;
            cx.defer_in(window, |v, _, cx| v.update_builtins(cx));
        }
        // Shown rulers take a band along the top and the leading edge;
        // the composition fits inside them (the first pane with 3D views).
        self.view.margin = match slot {
            Some(look) => look.inset,
            // Reserve a pasteboard for handles in Fit. Keep the smaller inset
            // in short split views, where every point matters.
            None => {
                (body_w.min(body_h) * 0.058)
                    .clamp(t.metrics.inset, t.metrics.inset * 2. + t.space.hair)
                    + if self.rulers { t.metrics.viewer_ruler } else { 0. }
            }
        };
        self.view.cover = slot.is_some_and(|look| look.cover);
        // Free View fills the whole viewer body; the shot keeps its fit.
        let free = self.view.cover
            || !flip::is_on(self)
                && self
                    .builtins
                    .gizmos
                    .as_ref()
                    .is_some_and(|g| g.read(cx).studio_free());
        if self.view.fill.replace(free) != free {
            // The other view's picture still shows: not in this shape.
            self.host.borrow_mut().hold_viewer_picture();
        }
        let scale = self.view.shown_scale(self.dimensions, self.zoom_limit());
        if (self.view.scale.replace(scale) != scale || stage_changed || place_changed)
            && let Some(gizmos) = &self.builtins.gizmos
        {
            gizmos.update(cx, |g, cx| g.redraw(cx));
        }
        self.host.borrow_mut().viewer_transform(
            self.dimensions,
            Some(scale),
            self.view.shown_pan(),
        );
        // A cropped canvas has its edges outside the pane: no outline.
        let cropped = free || self.host.borrow().viewer_crop.get().is_some();
        self.builtins.frame_outline.show(
            &self.host.borrow(),
            slot.is_none()
                && !cropped
                && !t.aqua()
                && crate::panels::needs_frame_outline(self.background, t.viewer_surround()),
            t.colors.separator,
            t.metrics.border,
        );
    }
}
pub(crate) fn is_inspector_section_slot(slot_id: &str) -> bool {
    pm_builtins::is_valid_slot(slot_id) && slot_id.starts_with("inspector.section:")
}

pub(crate) fn inspector_section_slot_order(slot_id: &str) -> (u8, usize, &str) {
    match slot_id {
        "inspector.section:top" => (0, 0, slot_id),
        "inspector.section:tool-defaults" => (0, 1, slot_id),
        "inspector.section:composition" => (1, 0, slot_id),
        "inspector.section:content" => (1, 1, slot_id),
        "inspector.section:transform" => (1, 2, slot_id),
        "inspector.section:effects" => (1, 3, slot_id),
        "inspector.section:masks" => (1, 4, slot_id),
        "inspector.section:bottom" => (1, 100, slot_id),
        _ => (1, 50, slot_id),
    }
}

impl Controller {
    /// Instantiates and returns all live inline `inspector.section:*` extension
    /// slot views partitioned into `(leading_slots, trailing_slots)` in deterministic
    /// section order.
    pub(crate) fn inspector_section_slots(
        &mut self,
        tokens: &pm_design::Tokens,
        scroll: &ScrollHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> (Vec<Entity<SurfaceView>>, Vec<Entity<SurfaceView>>) {
        if self.builtins.slots.is_empty() && self.builtins.pending_slots.is_empty() {
            return (vec![], vec![]);
        }
        let matches_section = |key: &str| {
            key.split_once(pm_builtins::SLOT_PREFIX)
                .is_some_and(|(_, slot)| is_inspector_section_slot(slot))
        };
        let controls = self.builtins.controls.clone();
        let ready_keys: Vec<String> = self
            .builtins
            .pending_slots
            .keys()
            .filter(|key| matches_section(key))
            .cloned()
            .collect();
        if let Some(runtime) = self.builtins.runtime.clone() {
            for key in ready_keys {
                if let Some(publication) = self.builtins.pending_slots.remove(&key) {
                    let natives = self.builtins.natives.clone();
                    let t = tokens.clone();
                    let rt = runtime.clone();
                    let c = controls.clone();
                    let view = cx.new(|cx| {
                        SurfaceView::new_with_controls(rt, publication, t, c, natives, window, cx)
                    });
                    view.update(cx, |v, _| v.grows = true);
                    self.builtins.slots.insert(key, view);
                }
            }
        }
        let mut entries: Vec<(String, String, Entity<SurfaceView>)> = self
            .builtins
            .slots
            .iter()
            .filter_map(|(key, view)| {
                let (_, slot) = key.split_once(pm_builtins::SLOT_PREFIX)?;
                is_inspector_section_slot(slot).then(|| {
                    (slot.to_owned(), key.clone(), view.clone())
                })
            })
            .collect();
        entries.sort_by(|a, b| {
            inspector_section_slot_order(&a.0)
                .cmp(&inspector_section_slot_order(&b.0))
                .then_with(|| a.1.cmp(&b.1))
        });
        let mut leading = Vec::new();
        let mut trailing = Vec::new();
        for (slot, _, view) in entries {
            view.update(cx, |v, cx| {
                v.attach(window, cx);
                v.scrolls_in(scroll);
                if v.tokens() != tokens || v.controls() != &controls {
                    v.retheme_with_controls(tokens.clone(), controls.clone(), cx);
                }
            });
            if inspector_section_slot_order(&slot).0 == 0 {
                leading.push(view);
            } else {
                trailing.push(view);
            }
        }
        (leading, trailing)
    }

    /// Lists all active and pending registered UI extension slots.
    pub fn active_slots(&self) -> Vec<Value> {
        let mut out = Vec::new();
        for key in self.builtins.slots.keys() {
            if let Some((ext, slot)) = key.split_once(pm_builtins::SLOT_PREFIX) {
                out.push(json!({
                    "key": key,
                    "extension": ext,
                    "slot": slot,
                    "inline": is_inspector_section_slot(slot),
                    "ready": true,
                }));
            }
        }
        for key in self.builtins.pending_slots.keys() {
            if let Some((ext, slot)) = key.split_once(pm_builtins::SLOT_PREFIX) {
                out.push(json!({
                    "key": key,
                    "extension": ext,
                    "slot": slot,
                    "inline": is_inspector_section_slot(slot),
                    "ready": false,
                }));
            }
        }
        out
    }

    /// Lists active inline `inspector.section:*` extension slots sorted in
    /// Properties section render order.
    pub fn active_inspector_section_slots(&self) -> Vec<Value> {
        let mut items: Vec<(String, String, bool)> = self
            .builtins
            .slots
            .keys()
            .filter_map(|key| {
                let (ext, slot) = key.split_once(pm_builtins::SLOT_PREFIX)?;
                is_inspector_section_slot(slot)
                    .then(|| (slot.to_owned(), ext.to_owned(), true))
            })
            .chain(self.builtins.pending_slots.keys().filter_map(|key| {
                let (ext, slot) = key.split_once(pm_builtins::SLOT_PREFIX)?;
                is_inspector_section_slot(slot)
                    .then(|| (slot.to_owned(), ext.to_owned(), false))
            }))
            .collect();
        items.sort_by(|a, b| {
            inspector_section_slot_order(&a.0)
                .cmp(&inspector_section_slot_order(&b.0))
                .then_with(|| a.1.cmp(&b.1))
        });
        items
            .into_iter()
            .map(|(slot, ext, ready)| {
                let (leading, rank, _) = inspector_section_slot_order(&slot);
                json!({
                    "slot": slot,
                    "extension": ext,
                    "position": if leading == 0 { "leading" } else { "trailing" },
                    "order": rank,
                    "ready": ready,
                })
            })
            .collect()
    }

    /// Instantiates and returns all live extension slot views targeting `slot_id`.
    pub(crate) fn slot_elements(
        &mut self,
        slot_id: &str,
        tokens: &pm_design::Tokens,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        if (self.builtins.slots.is_empty() && self.builtins.pending_slots.is_empty())
            || !pm_builtins::is_valid_slot(slot_id)
        {
            return vec![];
        }
        let horizontal = slot_id.starts_with("toolbar.")
            || slot_id.starts_with("statusBar.")
            || slot_id.starts_with("viewer.controls.");
        let matches_slot = |key: &str| {
            key.split_once(pm_builtins::SLOT_PREFIX)
                .is_some_and(|(_, slot)| slot == slot_id)
        };
        let controls = self.builtins.controls.clone();
        let ready_keys: Vec<String> = self
            .builtins
            .pending_slots
            .keys()
            .filter(|key| matches_slot(key))
            .cloned()
            .collect();
        if let Some(runtime) = self.builtins.runtime.clone() {
            for key in ready_keys {
                if let Some(publication) = self.builtins.pending_slots.remove(&key) {
                    let natives = self.builtins.natives.clone();
                    let t = tokens.clone();
                    let rt = runtime.clone();
                    let c = controls.clone();
                    let view = cx.new(|cx| {
                        SurfaceView::new_with_controls(rt, publication, t, c, natives, window, cx)
                    });
                    view.update(cx, |v, _| v.grows = true);
                    self.builtins.slots.insert(key, view);
                }
            }
        }
        let matching: Vec<Entity<SurfaceView>> = self
            .builtins
            .slots
            .iter()
            .filter(|(key, _)| matches_slot(key))
            .map(|(_, v)| v.clone())
            .collect();
        matching
            .into_iter()
            .map(|view| {
                view.update(cx, |v, cx| {
                    v.attach(window, cx);
                    if v.tokens() != tokens || v.controls() != &controls {
                        v.retheme_with_controls(tokens.clone(), controls.clone(), cx);
                    }
                });
                div()
                    .when(horizontal, |d| d.min_w(px(0.)).overflow_hidden())
                    .when(!horizontal, |d| d.w_full().flex_none())
                    .child(view)
                    .into_any_element()
            })
            .collect()
    }
    pub fn builtin_header(
        &mut self,
        id: &str,
        bounds: pm_shell::layout::Rect,
        tabbed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let header = self.own_builtin_header(id, bounds, tabbed, window, cx)?;
        let looks = id == "timeline" && flip::is_on(self);
        Some(if looks { flip::timeline_header(self, header, tabbed, cx) } else { header })
    }
    fn own_builtin_header(
        &mut self,
        id: &str,
        bounds: pm_shell::layout::Rect,
        tabbed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // Ensure the accepted header and body refer to the same native publication.
        // Only a drawn body places the timeline's native playhead and timecode:
        // a header folded over no body leaves them out.
        let place = self.builtins.timeline_place;
        let viewer_place = self.builtins.viewer_place;
        let _ = self.own_builtin_panel(id, bounds, window, cx);
        self.builtins.timeline_place = place;
        self.builtins.viewer_place = viewer_place;
        let view = self.builtins.views.get(id)?.clone();
        if !view.read(cx).has_header() || tabbed && view.read(cx).header_is_title() {
            return None;
        }
        let placed = view.read(cx).has_semantic(crate::review::notes::SWITCH);
        let header = self
            .builtins
            .headers
            .entry(id.into())
            .or_insert_with(|| cx.new(|cx| crate::v4_view::HeaderView::new(view, cx)))
            .clone();
        header.update(cx, |h, cx| h.set_tabbed(tabbed, cx));
        // Beside a group's tabs the header's actions take their own width
        // (the dock gives them a box as wide as its content): a cached view
        // is laid out only by the style it is given, so one there, asked for
        // the full width of a box sized by it, came out with none and the
        // panel's + and menu did not show. Drawn in place instead.
        // A viewer made over by an extension may have no place for the switch.
        let switch = self.builtins.client_switch.clone().filter(|_| id == "viewer" && !placed);
        let high = self.host.borrow().tokens.metrics.header;
        if tabbed {
            return Some(div().flex().flex_none().h_full().items_center().children(switch).child(header).into_any_element());
        }
        // Alone in its row: cached, drawn again only when its panel changes
        // (it observes the panel), not with every frame the window draws.
        let agent_pad = (id == "agent").then(|| {
            let m = self.host.borrow().tokens.metrics;
            ((m.agent_gap - m.pill_inset).max(0.), m.gap)
        });
        Some(
            div()
                .relative()
                .w_full()
                .when_some(agent_pad, |d, (left, right)| d.pl(px(left)).pr(px(right)))
                .child(header.cached(StyleRefinement::default().w_full()))
                .children(switch.map(|switch| div().absolute().top_0().left_0().w_full().h(px(high)).flex().items_center().justify_center().child(switch)))
                .into_any_element(),
        )
    }
    /// Retries a background Agent panel request up to 50 times (100 ms apart)
    /// while the panel's backing opens with its window.
    fn retry_agent_panel<T>(
        mut attempt: impl FnMut() -> std::result::Result<T, String>,
    ) -> std::result::Result<T, String> {
        let mut result = attempt();
        for _ in 0..50 {
            if result.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
            result = attempt();
        }
        result
    }
    /// Opens Settings directly on `page` (e.g. `"project"`, `"account"`,
    /// `"shortcuts"`, `"transcription"`).
    pub(crate) fn open_settings(
        &mut self,
        page: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = page.into();
        // An extension's page (the Store's Show History): its History is
        // read now, not only once the page asks for it.
        if let Some(id) = page.strip_prefix("extension:") {
            self.load_extension_history(id.to_owned(), cx);
        }
        self.builtins.settings_page = Some(page);
        self.show_builtin("settings", window, cx);
    }
    /// Settings › General › Bring My Workspace…: Settings gives way to the
    /// Agent panel, where a new thread asks for the After Effects workspace.
    pub(crate) fn bring_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_none() {
            self.message = "Open a project to bring your After Effects workspace into".into();
            cx.notify();
            return;
        }
        self.close_settings(cx);
        window.activate();
        self.show_builtin("agent", window, cx);
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        // The panel's backing opens with its window: wait for it off the
        // main thread, then start the thread there too (it saves).
        let started = cx
            .background_executor()
            .spawn(async move { Self::retry_agent_panel(|| runtime.bring_workspace()) });
        cx.spawn(async move |this, cx| {
            let result = started.await;
            let _ = this.update(cx, |v, cx| {
                v.message = match result {
                    Ok(true) => "Bringing your After Effects workspace".into(),
                    Ok(false) => {
                        "Connect an agent, then send the request in the Agent panel".into()
                    }
                    Err(_) => "Could not bring your After Effects workspace. Try again.".into(),
                };
                v.drain_builtins(cx);
                cx.notify();
            });
        })
        .detach();
    }
    /// Onboarding's prompt box: the Agent panel opens here and a thread in it
    /// takes the request. While the steps are up this window works unseen
    /// behind them, and they keep the front and the keys.
    pub(crate) fn send_interface_request(
        &mut self,
        request: pm_builtins::InterfaceRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        crate::first_run_request::note_editor(crate::first_run_request::Editor {
            window: window.window_handle(),
            controller: cx.entity().downgrade(),
        });
        if !crate::first_run_request::onboarding_up() {
            window.activate();
        }
        self.open_agent_from_launcher(window, cx);
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        // The panel's backing opens with its window: wait for it off the
        // main thread, then start the thread there too (it saves).
        let started = cx.background_executor().spawn(async move {
            Self::retry_agent_panel(|| runtime.send_interface_request(&request))
        });
        cx.spawn(async move |this, cx| {
            let result = started.await;
            let _ = this.update(cx, |v, cx| {
                match result {
                    Ok(true) => {}
                    Ok(false) => {
                        v.message =
                            "Connect your agent, then send the request in the Agent panel".into()
                    }
                    Err(error) => v.message = error,
                }
                v.drain_builtins(cx);
                cx.notify();
            });
        })
        .detach();
    }
    /// Onboarding's Edit Request: the agent stops where it is.
    pub(crate) fn stop_interface_request(&mut self, number: u64, cx: &mut Context<Self>) {
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = runtime.stop_interface_request(number) {
                    eprintln!("The interface request could not be stopped: {error}");
                }
            })
            .detach();
    }
    /// A panel's button asks the Agent (`agent.ask`): the Agent panel shows
    /// and a new thread in it sends `prompt` (or holds it in the composer
    /// while the model can't run).
    pub(crate) fn ask_agent(&mut self, prompt: String, window: &mut Window, cx: &mut Context<Self>) {
        if prompt.trim().is_empty() {
            return;
        }
        // Docked, it comes forward where it is; no second one pops up.
        self.open_agent_from_launcher(window, cx);
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        let asked = cx
            .background_executor()
            .spawn(async move { Self::retry_agent_panel(|| runtime.ask_agent(&prompt)) });
        cx.spawn(async move |this, cx| {
            let result = asked.await;
            let _ = this.update(cx, |v, cx| {
                if let Err(error) = result {
                    v.message = error;
                }
                v.drain_builtins(cx);
                cx.notify();
            });
        })
        .detach();
    }
    /// Prepares the embedded Agent panel with a pre-filled draft prompt (without
    /// sending) for the Store publish sidebar so the user can choose model,
    /// reasoning effort, and access before sending.
    pub(crate) fn open_store_agent_with_prompt(&mut self, prompt: String, cx: &mut Context<Self>) {
        self.close_agent(cx);
        self.start_builtins(cx);
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        let (mut facts, facts_io) = self.facts_deferred(cx);
        let prepared = cx.background_executor().spawn(async move {
            facts_io.resolve(&mut facts);
            runtime.update_facts(facts);
            if let Some(Ok(ticket)) = runtime.unpark("agent") {
                let _ = ticket.await;
            }
            if let Ok(ticket) = runtime.show("agent") {
                let _ = ticket.await;
            }
            Self::retry_agent_panel(|| {
                let _ = runtime.show("agent");
                runtime.draft_agent_prompt(&prompt)
            })
        });
        cx.spawn(async move |this, cx| {
            let _ = prepared.await;
            let _ = this.update(cx, |v, cx| {
                v.drain_builtins(cx);
                if let Some(view) = v.builtins.views.get("agent").cloned() {
                    view.update(cx, |view, cx| {
                        view.focus_when_ready("agent-composer-text", cx)
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }
    /// Renders the live editor Agent panel body for the Store's dismissible
    /// Agent sidebar.
    pub(crate) fn store_agent_panel(
        &mut self,
        bounds: pm_shell::layout::Rect,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.builtin_panel("agent", bounds, window, cx)
    }
    pub(crate) fn sync_agent_button(&self, cx: &App) {
        self.host.borrow().set_agent_button_context(
            self.session.is_some(),
            self.builtins.agent_shown || self.agent_open(cx),
        );
    }

    fn sync_agent_launcher(&self, cx: &App) -> (Option<String>, usize) {
        self.sync_agent_button(cx);
        let Some(runtime) = &self.builtins.runtime else {
            return (None, 0);
        };
        let (tasks, revision, active_thread) = runtime.agent_launcher_tasks();
        let panel_open =
            self.agent_open(cx) || (self.builtins.agent_docked && !self.builtins.agent_parked);
        let snapshot = pm_shell::agent_launcher::Snapshot {
            tasks: tasks
                .into_iter()
                .map(|(id, title, step, started_at, attention, running)| {
                    pm_shell::agent_launcher::Task {
                        id,
                        title,
                        step,
                        started_at,
                        attention,
                        running,
                    }
                })
                .collect(),
            panel_open,
            revision,
            active_thread,
        };
        let presence = snapshot.run_summary().map_or((None, 0), |(newest, others)| {
            ((!newest.step.is_empty()).then(|| newest.step.clone()), others)
        });
        self.host.borrow_mut().set_agent_launcher(snapshot);
        presence
    }
    /// Whether the Agent popover is showing (or on its way).
    pub fn agent_open(&self, cx: &App) -> bool {
        self.builtins.opening_windows.contains("agent")
            || self
                .builtins
                .windows
                .get("agent")
                .is_some_and(|w| cx.windows().contains(w))
    }
    /// The Agent popover goes away (Escape, a press outside it, the toolbar
    /// item, the panel's own close). Its conversation, draft and runs stay
    /// with the panel's model, so reopening shows them as they were.
    /// The popover was dragged onto a dock target and the workspace docked
    /// the panel there: the popover window goes, as Pin's does.
    pub fn agent_dropped_in(&mut self, cx: &mut Context<Self>) {
        if let Some(handle) = self.builtins.windows.remove("agent") {
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        }
        self.builtins.agent_parked = false;
        self.update_builtins(cx);
        cx.notify();
    }
    pub fn close_agent(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = self.builtins.windows.remove("agent") else {
            return;
        };
        let _ = handle.update(cx, |_, w, _| w.remove_window());
        self.sync_agent_launcher(cx);
        self.update_builtins(cx);
        let window = self.host.borrow().window.clone();
        crate::gpui_system::raise_if_active(&window, cx);
        cx.notify();
    }
    pub(crate) fn open_agent_from_launcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_agent_steer(cx);
        if self.builtins.agent_docked || self.builtins.agent_parked {
            self.host.borrow().send_command("panel:activate:agent", vec![]);
        } else {
            self.show_builtin("agent", window, cx);
        }
    }

    /// View ▸ Agent and its shortcut toggle the popover or parked panel.
    pub fn toggle_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_agent_steer(cx);
        if self.builtins.agent_docked {
            self.builtins.agent_parked = true;
            self.host.borrow().send_command("panel:park:agent", vec![]);
            return;
        }
        if std::mem::take(&mut self.builtins.agent_parked) {
            self.host.borrow().send_command("panel:show:agent", vec![]);
            return;
        }
        let dismissed = self.builtins.agent_dismissed.take();
        match agent_toggle(self.agent_open(cx), dismissed.map(|at| at.elapsed())) {
            AgentToggle::Close => self.close_agent(cx),
            AgentToggle::Open => self.show_builtin("agent", window, cx),
            AgentToggle::Keep => {}
        }
    }
    /// The popover stopped being the key window. A press in its editor
    /// (anywhere outside the popover) closes it; another window taking key
    /// (Settings, a file picker, another app) leaves it open.
    fn agent_resigned(&mut self, cx: &mut Context<Self>) {
        if self.builtins.agent_picking {
            return;
        }
        let editor = self.close_window;
        if agent_dismisses(
            self.agent_open(cx),
            editor.is_some() && cx.active_window() == editor,
        ) {
            self.close_agent(cx);
            self.builtins.agent_dismissed = Some(std::time::Instant::now());
        }
    }
    pub fn show_builtin(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        // The Export sheet stands over a project in front: never over Home,
        // whatever asked for it (PM-472).
        if id == "export" && (self.session.is_none() || self.home_visible) {
            return;
        }
        self.start_builtins(cx);
        if id == "export" {
            self.look_for_renders(cx);
        }
        if id == "settings" {
            // Settings › Interface: the interface as it looks now.
            self.picture_interface(std::time::Duration::ZERO, cx);
        }
        // The drawn Settings window has none of these pages. Measuring
        // storage also republishes every editor panel when it finishes.
        if id == "settings" && cfg!(target_os = "macos") {
            // Settings › Media shows the protected folders as they are now,
            // and Settings › Storage what both folders take now.
            self.refresh_waiting_folders(cx);
            self.refresh_storage(cx);
            // Settings › Account shows the plan and credits as they are now:
            // an Aero turn since the last read spent some.
            cx.defer(crate::cloud::refresh_billing);
            // And Settings › Workspaces the workspace they are in.
            let new = !self.builtins.windows.contains_key(id);
            let this = cx.entity();
            cx.defer(move |cx| {
                let place = this.read(cx).place(cx);
                crate::collab::settings::opened(place, new, cx);
            });
        }
        if id == "settings" {
            // Settings is a window of its own, one for the app (PM-375): an
            // open one comes forward on the page asked for; one another
            // editor hosts closes, and this editor's opens in its place.
            self.take_settings_from_others(cx);
            if let Some(existing) = self.builtins.windows.get(id).copied()
                && existing.update(cx, |_, w, _| w.activate()).is_ok()
            {
                if let Some(page) = self.builtins.settings_page.take()
                    && let Some(runtime) = self.builtins.runtime.clone()
                {
                    cx.background_executor()
                        .spawn(async move {
                            if let Ok(ticket) = runtime.show_section("settings", &page) {
                                let _ = ticket.await;
                            }
                        })
                        .detach();
                }
                return;
            }
        }
        if self.builtins.opening_windows.contains(id) {
            return;
        }
        if let Some(existing) = self.builtins.windows.get(id).copied()
            && (existing.update(cx, |_, w, _| w.activate()).is_ok() || window_stands(&existing, cx))
        {
            if id == "export" {
                self.look_for_links(cx);
            }
            return;
        }
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        self.builtins.opening_windows.insert(id.into());
        if id == "agent" { self.sync_agent_launcher(cx); }
        let owner = cx.entity();
        let panel = id.to_string();
        let m = self.host.borrow().tokens.metrics;
        let agent_minimum = (id == "agent").then(|| {
            self.builtins.views.get("agent").map_or_else(
                || self.host.borrow().tokens.agent_panel_minimum_height(),
                |view| view.read(cx).agent_panel_minimum_height(),
            )
        });
        let (width, height, kind) = match id {
            "agent" => (
                m.agent_width,
                m.agent_height
                    .min(f32::from(window.viewport_size().height) - m.toolbar - m.status - 2. * m.gap)
                    .max(agent_minimum.unwrap()),
                WindowKind::PopUp,
            ),
            "settings" => (
                pm_shell::settings_window::default_size().0 as f32,
                pm_shell::settings_window::default_size().1 as f32,
                WindowKind::Normal,
            ),
            _ => (m.sheet_width_wide, m.settings_height, WindowKind::Dialog),
        };
        self.builtins
            .window_sizes
            .insert(id.into(), (width, height));
        // The agent popover hangs from the toolbar's trailing Agent button;
        // other panel windows cascade from the editor's top-left corner.
        let editor = window.bounds();
        let origin = if id == "agent" {
            // Where it was last put down, still inside this window below
            // its toolbar; else under the toolbar's Agent item.
            let (x, y) = self.builtins.agent_place.unwrap_or((
                f32::from(editor.size.width) - width - m.gap,
                m.toolbar + m.gap,
            ));
            let x = x.min(f32::from(editor.size.width) - width).max(0.);
            let y = y.min(f32::from(editor.size.height) - height).max(m.toolbar);
            editor.origin + point(px(x), px(y))
        } else {
            editor.origin + point(px(m.toolbar), px(m.toolbar))
        };
        // Settings opens on the page asked for, else the one it was left on.
        let page = (id == "settings")
            .then(|| {
                self.builtins
                    .settings_page
                    .take()
                    .or_else(pm_shell::settings_window::remembered_section)
            })
            .flatten();
        let id = id.to_owned();
        let popover = (id == "agent").then(|| self.host.borrow().tokens.clone());
        // Export is a sheet on the window that asked for it; the Agent popover
        // sits above it as its child window (P-CHILD).
        let asked = window.window_handle();
        let parent = (kind != WindowKind::Normal).then_some(asked);
        // Opening GPUI renders the new root synchronously. Do it after this
        // Controller update so the window can acquire its published panel safely.
        // The panel's first publication in this window already knows where it is shown.
        let (mut facts, facts_io) = self.facts_deferred(cx);
        let export_inventory = (id == "export")
            .then(|| self.published.as_ref())
            .flatten()
            .map(|p| {
                (
                    p.snapshot.clone(),
                    crate::project_extensions::Inventory::new(self, &p.snapshot),
                )
            });
        #[cfg(test)]
        let before_mount = self.builtins.before_export_mount.take();
        cx.spawn(async move |this, cx| {
            #[cfg(test)]
            if id == "export" && let Some(wait) = before_mount {
                let _ = wait.recv().await;
            }
            let told = runtime.clone();
            let page_for = page.clone();
            let id_for = id.clone();
            let run_show = {
                let this = this.clone();
                let runtime = runtime.clone();
                async move |cx: &mut AsyncApp| {
                    let unparked = {
                        let told = told.clone();
                        let id_for = id_for.clone();
                        cx.background_executor()
                            .spawn(async move {
                                facts_io.resolve(&mut facts);
                                told.update_facts(facts);
                                if let Some((snapshot, inventory)) = export_inventory {
                                    let bundle = inventory.collect(&snapshot, true);
                                    told.set_export_extensions(json!(bundle.entries));
                                }
                                // Window-hosted panels (`settings`, `export`) park while closed;
                                // mount them on demand (hitting the shared V8 CodeCache) before
                                // delivering `show` / `show_section`.
                                match told.unpark(&id_for) {
                                    Some(Ok(ticket)) => {
                                        ticket.await.ok().map(|eval| eval.generation.number)
                                    }
                                    _ => None,
                                }
                            })
                            .await
                    };
                    if let Some(generation) = unparked {
                        let _ = this.update(cx, |v, cx| {
                            if v.builtins.owns_runtime(&runtime) {
                                v.builtins.generations.insert(id_for.clone(), generation);
                                v.builtins.ready.insert(id_for.clone());
                                v.drain_builtins(cx);
                            }
                        });
                    }
                    let id_show = id_for.clone();
                    cx.background_executor()
                        .spawn(async move {
                            let shown = match &page_for {
                                Some(page) => told.show_section(&id_show, page),
                                None => told.show(&id_show),
                            };
                            if let Ok(ticket) = shown {
                                let _ = ticket.await;
                            }
                            // Reopening the same page need not change the
                            // model. Ask it for its sidebar before we draw.
                            #[cfg(not(target_os = "macos"))]
                            if id_show == "settings"
                                && let Ok(ticket) = told.panel_act("settings", &json!({ "tell": true }))
                            {
                                let _ = ticket.await;
                            }
                        })
                        .await;
                    let _ = this.update(cx, |v, cx| {
                        if v.builtins.owns_runtime(&runtime) {
                            v.drain_builtins(cx);
                            // A parked sheet can't hear Send To. Start following links
                            // after show, so a slow mount can't outlast the first poll.
                            if id_for == "export" {
                                v.look_for_links(cx);
                            }
                        }
                    });
                }
            };
            // AppKit keeps Settings hidden while its page mounts. A drawn
            // window is visible from its first frame, so await its page here.
            if cfg!(target_os = "macos") && id == "settings" {
                cx.spawn(async move |cx| run_show(cx).await).detach();
            } else {
                run_show(cx).await;
            }
            let current = this
                .update(cx, |v, _| {
                    let current = v
                        .builtins
                        .runtime
                        .as_ref()
                        .is_some_and(|r| Arc::ptr_eq(r, &runtime));
                    // A stale open must not leave the panel marked as opening:
                    // every later Settings/Export/Agent request would be ignored.
                    if !current {
                        v.builtins.opening_windows.remove(&id);
                    }
                    current
                })
                .unwrap_or(false);
            if !current {
                return;
            }
            // Off the Mac the Export sheet stands over the editor itself.
            #[cfg(not(target_os = "macos"))]
            if let Some(editor) = parent
                && id == "export"
            {
                let _ = this.update(cx, |v, cx| {
                    v.builtins.opening_windows.remove(&id);
                    v.builtins.windows.insert(id.clone(), editor);
                    crate::sheets::export::open(cx.entity(), &v.host.borrow().window);
                    v.update_builtins(cx);
                    cx.notify();
                });
                return;
            }
            let dialog = kind == WindowKind::Dialog;
            let mut options = WindowOptions::new().kind(kind);
            options.parent = parent;
            if id == "settings" {
                options = pm_shell::side_window::options(options, Some(asked));
            }
            if popover.is_some() {
                // AppKit never drags the popover: the app moves it by its
                // header (`popover_drag`), held in the editor, no event
                // reaching what is under it.
                options.is_movable = false;
                options.window_min_size = agent_minimum.map(|height| size(px(m.min_panel), px(height)));
                // Clear GPUI content over the native material (language §12).
                options = crate::gpui_system::see_through(options);
            }
            if dialog {
                options.is_resizable = false;
                options.is_minimizable = false;
                options.is_movable = false;
            }
            let settings = panel == "settings";
            // open_window draws the panel synchronously, outside the usual
            // displayLayer guard. AppKit has aborted in addSubview when that
            // first draw mounts a text field. Queue native attachments until
            // the next main-queue turn, just as for an AppKit-driven draw.
            #[cfg(target_os = "macos")]
            let first_draw = gpui_macos::hierarchy::DisplayPass::enter();
            let result = cx.open_window(
                options
                    // Settings uses AppKit chrome under its toolbar. Elsewhere
                    // it draws the window's buttons itself.
                    .titlebar((settings && cfg!(target_os = "macos")).then(|| TitlebarOptions {
                        title: Some("Settings".into()),
                        appears_transparent: false,
                        ..Default::default()
                    }))
                    .window_bounds(Some(WindowBounds::Windowed(Bounds::new(
                        origin,
                        size(px(width), px(height)),
                    )))),
                |window, cx| {
                    if let Some(tokens) = &popover {
                        pm_shell::popover_frame(window, tokens);
                    }
                    #[cfg(not(target_os = "macos"))]
                    let chrome = if settings {
                        window.set_window_title("Settings");
                        crate::settings_window::install(owner.clone(), cx)
                    } else {
                        None
                    };
                    #[cfg(target_os = "macos")]
                    let chrome = None;
                    cx.new(|cx| {
                        cx.observe(&owner, |_, _, cx| cx.notify()).detach();
                        let keys = PopoverKeys::new(cx);
                        // A sheet's Return and Escape reach it before
                        // anything inside is clicked.
                        if panel == "export" {
                            keys.claim(window, cx);
                        }
                        if panel == "agent" {
                            // Its own keys reach it from the first moment,
                            // before anything inside is clicked.
                            keys.claim(window, cx);
                            // A press anywhere in the editor closes the
                            // popover, as a popover does (the original app's
                            // outside-press dismissal).
                            cx.observe_window_activation(
                                window,
                                |this: &mut SurfaceWindow, window, cx| {
                                    if window.is_window_active() {
                                        // Key again (a reopen, a return from
                                        // another window): Escape still reaches
                                        // it with nothing inside focused.
                                        this.keys.claim(window, cx);
                                        return;
                                    }
                                    let owner = this.owner.clone();
                                    cx.spawn(async move |_, cx| {
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(60))
                                            .await;
                                        let _ = owner.update(cx, |v, cx| v.agent_resigned(cx));
                                    })
                                    .detach();
                                },
                            )
                            .detach();
                        }
                        if panel == "settings" {
                            // Not seen before it has something in it
                            // (`settings_window::install`).
                            #[cfg(target_os = "macos")]
                            if let Some(window) = pm_shell::os_window(window) {
                                window.setAlphaValue(0.);
                            }
                            cx.observe_window_appearance(
                                window,
                                |this: &mut SurfaceWindow, window, cx| {
                                    if let Some(chrome) = &this.chrome {
                                        chrome.update_sidebar_appearance();
                                    }
                                    cx.notify();
                                    cx.spawn_in(window, async move |this, cx| {
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(120))
                                            .await;
                                        let _ = this.update(cx, |_, cx| cx.notify());
                                    })
                                    .detach();
                                },
                            )
                            .detach();
                        }
                        SurfaceWindow {
                            owner,
                            panel,
                            keys,
                            drag: None,
                            cancelled_press: false,
                            editor: parent,
                            chrome,
                        }
                    })
                },
            );
            #[cfg(target_os = "macos")]
            drop(first_draw);
            let _ = this.update(cx, |v, cx| {
                v.builtins.opening_windows.remove(&id);
                let agent = id == "agent";
                match result {
                    Ok(handle) => {
                        // The popover opens ready to type: its composer
                        // takes the keys once mounted, those typed before it
                        // included (`SurfaceView::focus_when_ready`).
                        if id == "agent"
                            && let Some(view) = v.builtins.views.get("agent").cloned()
                        {
                            view.update(cx, |view, cx| {
                                view.focus_when_ready("agent-composer-text", cx)
                            });
                        }
                        // Settings' AppKit frame goes on once GPUI hears its
                        // view's size changes (after the window is built).
                        #[cfg(target_os = "macos")]
                        if settings {
                            let owner = cx.entity();
                            cx.defer(move |cx| {
                                let Ok(view) = handle.update(cx, |_, window, _| {
                                    pm_shell::appkit::gpui_view(window)
                                }) else {
                                    return;
                                };
                                // Whatever becomes of the panel, its window
                                // is seen.
                                if let Some(view) = view.clone() {
                                    cx.spawn(async move |cx| {
                                        cx.background_executor()
                                            .timer(std::time::Duration::from_millis(400))
                                            .await;
                                        crate::settings_window::seen(&view);
                                    })
                                    .detach();
                                }
                                let chrome = view.and_then(|view| {
                                    crate::settings_window::install(view, owner, cx)
                                });
                                // AppKit's layout told GPUI of the view's new
                                // size while the app was busy (here), which
                                // GPUI drops: it reads it now.
                                let _ = handle.update(cx, |w, window, cx| {
                                    w.chrome = chrome;
                                    window.bounds_changed(cx);
                                });
                            });
                        }
                        if settings {
                            let owner = cx.entity().downgrade();
                            let watch = crate::settings_window::watch_close(
                                handle.window_id(),
                                {
                                    let owner = owner.clone();
                                    move |cx| {
                                        let _ = owner.update(cx, |v, cx| v.settings_closed(cx));
                                    }
                                },
                                cx,
                            );
                            // It stands over its editor and goes with it.
                            #[cfg(not(target_os = "macos"))]
                            let watch = gpui::Subscription::join(
                                watch,
                                crate::settings_window::watch_close(
                                    asked.window_id(),
                                    move |cx| {
                                        let _ = owner.update(cx, |v, cx| v.close_settings(cx));
                                    },
                                    cx,
                                ),
                            );
                            v.builtins.settings_watch = Some(watch);
                        }
                        v.builtins.windows.insert(id, handle.into());
                        #[cfg(not(target_os = "macos"))]
                        if settings {
                            crate::telemetry::settings_opened(handle.into());
                        }
                        // Drawn Settings has just received its facts and
                        // mounted its page. Opening it changes no editor panel.
                        if settings && cfg!(not(target_os = "macos")) {
                            return;
                        }
                        // The panel learns where it is shown now (the
                        // popover's header has Pin, the docked one does not).
                        v.update_builtins(cx);
                        // Docked again while it opened: the dock has it.
                        if agent && v.builtins.agent_docked {
                            v.close_agent(cx);
                        }
                    }
                    Err(error) => v.message = error.to_string(),
                }
                if agent {
                    v.sync_agent_button(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
    /// Closes the Export sheet. The sheet has no close button of its own.
    pub(crate) fn close_export_sheet(&mut self, cx: &mut Context<Self>) {
        self.builtins.export_preview = None;
        if let Some(handle) = self.builtins.windows.remove("export") {
            #[cfg(not(target_os = "macos"))]
            {
                let _ = handle;
                crate::sheets::export::close(cx.entity_id());
            }
            #[cfg(target_os = "macos")]
            let _ = handle.update(cx, |_, w, _| w.remove_window());
        }
    }
    /// A viewer double-click on an imported model's part: Properties opens
    /// and scrolls to that material slot's section (`None` leaves it).
    pub fn focus_part(&mut self, layer: &str, slot: Option<u64>, cx: &mut Context<Self>) {
        let seq = self.part_focus.as_ref().map_or(0, |f| f.2) + 1;
        self.part_focus = slot.map(|slot| (layer.to_owned(), slot, seq));
        self.update_builtins(cx);
        if let Some(slot) = slot
            && let Some(view) = self.builtins.views.get("inspector").cloned()
        {
            view.update(cx, |v, cx| {
                v.reveal_semantic(format!("section:3d.part.{slot}"), cx)
            });
        }
    }
    pub fn open_builtin_composition(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(p) = &self.published else {
            return;
        };
        if p.snapshot.open_comp().as_deref() == Some(id) {
            return;
        }
        let Some(root) = p.snapshot.root() else {
            return;
        };
        if pm_kernel::model::comp_node(root, Some(id)).is_none() {
            return;
        }
        if let Some(viewer) = &self.viewer {
            let _ = viewer.command(pm_protocol::clock::TransportCommand::Pause);
        }
        self.call(
            pm_kernel::Call::OpenComposition {
                comp_id: id.into(),
                document: p.snapshot.doc_id,
            },
            cx,
        );
    }
    pub fn focus_builtin_group(
        &mut self,
        group: Option<String>,
        clear_selection: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = &self.published else {
            return;
        };
        let Some(root) = p.snapshot.root() else {
            return;
        };
        if let Some(id) = group.as_deref() {
            let layers = pm_kernel::model::list_layers(root, None);
            if !layers.iter().any(|l| l.id == id && l.kind == "group") {
                return;
            }
        }
        let current = pm_panel_timeline::focused_group_for_published(p);
        if current == group {
            return;
        }
        let Some(project) = self.session.as_ref().map(|s| s.project.clone()) else {
            return;
        };
        let kernel = self.kernel.clone();
        let next_group = group.clone();
        cx.spawn(async move |_, _| {
            use pm_kernel::state::{STATE_CHANGED, StateOp, StateTransaction};
            let mut state = kernel.state();
            for attempt in 1..=8 {
                let mut ui = state.ui.get(&project).cloned().unwrap_or_default();
                let mut timeline = ui.timeline.as_object().cloned().unwrap_or_default();
                let mut native = timeline
                    .get("nativeModel")
                    .and_then(pm_model::Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                native.insert(
                    "focusedGroup",
                    next_group
                        .as_deref()
                        .map(pm_model::Value::from)
                        .unwrap_or(pm_model::Value::Null),
                );
                timeline.insert("nativeModel", pm_model::Value::Object(native));
                ui.timeline = Arc::new(pm_model::Value::Object(timeline));
                match kernel
                    .state_transaction(StateTransaction {
                        expected_revision: Some(state.revision),
                        ops: vec![StateOp::Ui {
                            project: project.clone(),
                            next: ui,
                        }],
                    })
                    .await
                {
                    Some(Ok(_)) | None => break,
                    Some(Err(pm_kernel::KernelFailure::Storage(m)))
                        if m == STATE_CHANGED && attempt < 8 =>
                    {
                        state = kernel.state();
                    }
                    Some(Err(_)) => break,
                }
            }
        })
        .detach();
        if clear_selection {
            self.call(
                pm_kernel::SelectionCall::Layers {
                    ids: Vec::new(),
                    add: false,
                }
                .user()
                .into(),
                cx,
            );
        }
    }
    pub fn builtin_platform(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(runtime) = self.builtins.runtime.clone() else {
            return;
        };
        while let Some(request) = self.builtins.requests.pop_front() {
            // The Export sheet asks for its 3D estimate from its first
            // snapshot, before the panel is marked ready. The request only
            // asks the viewer to measure and edits nothing, so it never
            // waits on the panel.
            let measure_only = answers_before_ready(&request.operation);
            if !measure_only
                && (!self.builtins.ready.contains(&request.panel)
                    || self.builtins.generations.get(&request.panel) != Some(&request.generation))
            {
                runtime.platform_reply(request.id, Err("Panel is not ready".into()));
                continue;
            }
            let result = match request.operation.as_str() {
                "screen.action" if pm_builtins::SCREENS.contains(&request.panel.as_str()) => {
                    self.screen_action(&request.panel, &request.input, cx)
                }
                "chrome.statusBar.action" if request.panel == "status-bar" => {
                    match request.input["kind"].as_str() {
                        Some("workspace") => {
                            if let Ok(shell) = self.shell_entity() {
                                let at = request.input["x"].as_f64().zip(request.input["y"].as_f64())
                                    .filter(|(x, y)| x.is_finite() && y.is_finite())
                                    .and_then(|(x, y)| self.builtins.views.get("status-bar")
                                        .map(|view| view.read(cx).window_point(x as f32, y as f32)))
                                    .unwrap_or_else(|| window.mouse_position());
                                shell.read(cx).status_workspace_menu(at);
                            }
                        }
                        Some("offline") => self.show_offline_media(cx),
                        Some("command") => {
                            if let Some(command) = request.input["command"].as_str() {
                                self.host.borrow().send_command(command, vec![]);
                            }
                        }
                        _ => {}
                    }
                    Ok(Value::Null)
                }
                "viewer.action" => {
                    if let Some(pm_builtins::PlatformAction::Viewer(action)) = request.typed {
                        use pm_panel_viewerchrome::{HostAction, TransportAction};
                        match action {
                            HostAction::Transport(TransportAction::Seek(time)) => self.seek(time),
                            HostAction::Transport(TransportAction::Pause) => {
                                if let Some(viewer) = &self.viewer {
                                    let _ = viewer.command(pm_protocol::clock::TransportCommand::Pause);
                                }
                            }
                            HostAction::Transport(TransportAction::Step(frames)) => {
                                self.host.borrow().send_command("stepFrames", vec![json!(frames)]);
                            }
                            HostAction::Transport(TransportAction::Toggle) => {
                                self.host.borrow().send_command("play", vec![]);
                            }
                            HostAction::Transport(TransportAction::Start) => {
                                self.host.borrow().send_command("gotoStart", vec![]);
                            }
                            HostAction::Transport(TransportAction::End) => {
                                self.host.borrow().send_command("gotoEnd", vec![]);
                            }
                            HostAction::Transport(TransportAction::WorkIn) => {
                                self.host.borrow().send_command("gotoWorkIn", vec![]);
                            }
                            HostAction::Transport(TransportAction::WorkOut) => {
                                self.host.borrow().send_command("gotoWorkOut", vec![]);
                            }
                            HostAction::OpenComposition(id) => {
                                self.open_builtin_composition(&id, cx);
                            }
                            HostAction::FocusGroup(group) => {
                                let group = group.filter(|s| !s.is_empty());
                                self.focus_builtin_group(group, true, cx);
                            }
                            HostAction::Command { id, args } => {
                                let args = args
                                    .iter()
                                    .map(|v| {
                                        serde_json::from_str(&pm_model::json::to_canonical_string(v))
                                            .unwrap_or(Value::Null)
                                    })
                                    .collect();
                                self.host.borrow().send_command(&id, args);
                            }
                            other => {
                                self.message = format!("Native action unavailable: {other:?}");
                            }
                        }
                    }
                    Ok(Value::Null)
                }
                "timeline.effect" => {
                    match request.input["kind"].as_str() {
                        Some("seek") => {
                            if let Some(time) = request.input["time"].as_f64() {
                                self.seek(time);
                            }
                        }
                        Some("status") => {
                            if let Some(message) = request.input["message"].as_str() {
                                self.note(message.to_owned(), cx);
                            }
                        }
                        Some("pause") => {
                            if let Some(viewer) = &self.viewer {
                                let _ = viewer.command(pm_protocol::clock::TransportCommand::Pause);
                            }
                        }
                        Some("command") => {
                            let name = request.input["name"].as_str().unwrap_or("");
                            let args = request.input["args"]
                                .as_array()
                                .cloned()
                                .unwrap_or_default();
                            self.host.borrow().send_command(name, args);
                        }
                        Some("compositionSettings") => {
                            self.composition_sheet(
                                true,
                                request.input["id"].as_str().map(str::to_owned),
                                cx,
                            );
                        }
                        Some("openComposition") => {
                            self.open_builtin_composition(
                                request.input["id"].as_str().unwrap_or(""),
                                cx,
                            );
                        }
                        Some("focusGroup") => {
                            let group = request.input["id"]
                                .as_str()
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned);
                            self.focus_builtin_group(group, true, cx);
                        }
                        _ => {
                            self.message =
                                format!("Native action unavailable: {}", request.input["action"])
                        }
                    }
                    Ok(Value::Null)
                }
                "project.effect" => {
                    let effect = match request.typed {
                        Some(pm_builtins::PlatformAction::Project(effect)) => Ok(effect),
                        _ => serde_json::from_value::<pm_panel_media::HostRequest>(
                            request.input.clone(),
                        ),
                    };
                    match effect {
                        Ok(effect)
                            if self.published.as_ref().is_some_and(|p| {
                                p.project == effect.owner.project
                                    && p.snapshot.doc_id == effect.owner.document
                                    && p.revision() == effect.owner.revision
                            }) =>
                        {
                            match effect.effect {
                                pm_panel_media::Effect::Deleted { message } => {
                                    let owner = effect.owner;
                                    crate::v4_native::announce(&self.host.borrow().window, &message);
                                    let kernel = self.kernel.clone();
                                    self.action_toast = Some(cx.new(|cx| {
                                        crate::action_toast::ToastView::new(
                                            message,
                                            move |cx| {
                                                let pending = kernel.call(
                                                    &owner.project,
                                                    pm_kernel::Request::new(
                                                        pm_kernel::Caller::native(),
                                                        pm_kernel::HistoryCall::Undo,
                                                    )
                                                    .with_document(owner.document)
                                                    .outside_revision(owner.revision),
                                                );
                                                cx.spawn(async move |_| {
                                                    let _ = pending.await;
                                                })
                                                .detach();
                                            },
                                            cx,
                                        )
                                    }));
                                    cx.notify();
                                }
                                pm_panel_media::Effect::OpenComposition(id) => {
                                    self.open_builtin_composition(&id, cx)
                                }
                                pm_panel_media::Effect::CompositionSettings(id) => {
                                    self.composition_sheet(true, Some(id), cx)
                                }
                                pm_panel_media::Effect::NewComposition => {
                                    self.composition_sheet(false, None, cx)
                                }
                                pm_panel_media::Effect::Reveal { path, .. } => {
                                    let path = std::path::Path::new(&path);
                                    if path.exists() {
                                        crate::platform::reveal(path);
                                    }
                                }
                                pm_panel_media::Effect::PickFiles { replace } => {
                                    let place = replace.is_none();
                                    self.pick_media(replace, place, cx)
                                }
                                pm_panel_media::Effect::PickFolder { folder } => {
                                    self.pick_media_folder(folder, cx)
                                }
                                // A drop on the panel: assets only, no layers. Option
                                // keeps a dropped folder's files apart instead of
                                // offering them as a sequence.
                                pm_panel_media::Effect::Import {
                                    files,
                                    folder,
                                    as_folder,
                                } => self.import_to_panel(
                                    files.into_iter().map(Into::into).collect(),
                                    folder,
                                    as_folder,
                                    cx,
                                ),
                                pm_panel_media::Effect::Download(id) => {
                                    self.get_originals(vec![id], cx)
                                }
                                pm_panel_media::Effect::Renditions { action, assets } => {
                                    self.renditions(action, assets, cx)
                                }
                                pm_panel_media::Effect::GetOriginals(assets) => {
                                    self.get_originals(assets, cx)
                                }
                                pm_panel_media::Effect::StopOriginals => self.stop_originals(cx),
                                // Space on the selection: Quick Look, as in Finder.
                                pm_panel_media::Effect::TogglePreview(id)
                                | pm_panel_media::Effect::ShowPreview(id) => {
                                    let runtime = self.builtins.runtime.clone();
                                    cx.spawn(async move |this, cx| {
                                        let selection = match runtime {
                                            Some(runtime) => cx
                                                .background_executor()
                                                .spawn(async move { runtime.project_selection() })
                                                .await,
                                            None => Vec::new(),
                                        };
                                        let _ = this.update(cx, |v, _| {
                                            let names = v.asset_names();
                                            let files = quick_look_files(
                                                &selection,
                                                &id,
                                                &v.media_base.originals,
                                            )
                                            .into_iter()
                                            .map(|(id, path)| {
                                                let name = names.get(&id).cloned().unwrap_or_else(
                                                    || {
                                                        path.file_name()
                                                            .map(|n| {
                                                                n.to_string_lossy().into_owned()
                                                            })
                                                            .unwrap_or_default()
                                                    },
                                                );
                                                (path, name)
                                            })
                                            .collect();
                                            crate::quick_look::toggle(files);
                                        });
                                    })
                                    .detach();
                                }
                                // Double-click or Return on a ready item, and the
                                // item menus (v1 `addFromAsset`, `Comps.fromAsset`,
                                // `Comps.addToTimeline`).
                                pm_panel_media::Effect::AddAsset(id) => {
                                    self.add_to_timeline(&[id], &[], cx)
                                }
                                pm_panel_media::Effect::NestComposition(id) => {
                                    self.add_to_timeline(&[], &[id], cx)
                                }
                                pm_panel_media::Effect::NewCompFromAsset(id) => {
                                    self.new_comp_from_asset(&id, cx)
                                }
                                pm_panel_media::Effect::InterpretFootage(id) => {
                                    self.interpret_asset_sheet(id, cx)
                                }
                                pm_panel_media::Effect::ConfirmDelete {
                                    token,
                                    assets,
                                    references,
                                } => self.confirm_delete_media(
                                    effect.owner.clone(),
                                    token,
                                    &assets,
                                    references,
                                    cx,
                                ),
                                pm_panel_media::Effect::Focus(_)
                                | pm_panel_media::Effect::ClearPreview => {}
                                other => {
                                    self.message =
                                        format!("Native media action unavailable: {other:?}")
                                }
                            }
                            Ok(Value::Null)
                        }
                        _ => Err("Media action belongs to a retired publication".into()),
                    }
                }
                "media.settings" => {
                    self.media_settings(&request.input, cx);
                    Ok(Value::Null)
                }
                "workspaces.settings" if self.extension_row(&request.input, cx) => Ok(Value::Null),
                "workspaces.settings" => {
                    let at = crate::collab::person::At {
                        window: self.settings_window(cx),
                        tokens: self.host.borrow().tokens.clone(),
                    };
                    let input = request.input.clone();
                    // What it does tells every window: after this one's update.
                    cx.defer(move |cx| crate::collab::settings::act(&input, at, cx));
                    Ok(Value::Null)
                }
                "project.notes" => {
                    self.project_notes(&request.input, cx);
                    Ok(Value::Null)
                }
                "storage.settings" => {
                    self.storage_settings(&request.input, cx);
                    Ok(Value::Null)
                }
                // The Export sheet's 3D estimate: the viewer measures the
                // shot on its idle worker; the state comes back in the facts.
                "export.estimate" => {
                    let n = |k: &str| request.input[k].as_u64().unwrap_or(0);
                    // Measure the viewer's current scene (its stamp, not the
                    // last drawn frame's, which may already be superseded).
                    if let Some(viewer) = &self.viewer
                        && let Some(stamp) = viewer.stamp()
                        && n("width") > 0
                        && n("height") > 0
                    {
                        let time = viewer
                            .status()
                            .frame
                            .map_or(pm_protocol::common::Ticks::ZERO, |f| f.time);
                        if let Err(error) = viewer.estimate_studio_export_scaled(
                            stamp,
                            time,
                            pm_protocol::common::Size::new(n("width") as u32, n("height") as u32),
                            n("frames").max(1),
                            request.input["renderScale"].as_f64().unwrap_or(1.) as f32,
                            request.input["high"] == true,
                        ) {
                            eprintln!("Studio export estimate not started: {error}");
                        }
                    }
                    Ok(Value::Null)
                }
                "export.begin" | "export.retry" | "export.without" => {
                    // The 3D estimate measures the GPU the export now uses.
                    if let Some(viewer) = &self.viewer {
                        viewer.cancel_export_estimate("an export started");
                    }
                    self.begin_builtin_export(
                        request.input.clone(),
                        request.operation != "export.begin",
                        request.operation == "export.without",
                        cx,
                    );
                    Ok(Value::Null)
                }
                "export.ask" => {
                    self.ask_someone(&request.input, cx);
                    Ok(Value::Null)
                }
                "export.ask.press" => {
                    self.asking_pressed(request.input["action"].as_str().unwrap_or(""), cx);
                    Ok(Value::Null)
                }
                "export.send" => {
                    self.send_link(&request.input, cx);
                    Ok(Value::Null)
                }
                "export.send.press" => {
                    self.link_pressed(request.input["action"].as_str().unwrap_or(""), cx);
                    Ok(Value::Null)
                }
                "export.destination.choose" => {
                    self.choose_builtin_export_destination(request.input.clone(), cx);
                    Ok(Value::Null)
                }
                "export.queue.add" => {
                    self.begin_export_mode(request.input["options"].clone(), false, false, true, cx);
                    Ok(Value::Null)
                }
                "export.queue.list" => { self.publish_render_queue(); Ok(Value::Null) }
                "export.queue.render" => { self.render_pending(cx); Ok(Value::Null) }
                "export.queue.action" => {
                    let id = request.input["id"].as_u64().unwrap_or(0);
                    let action = request.input["action"].as_str().unwrap_or("").to_owned();
                    let retry = action == "retry";
                    let store = crate::render_queue::store(&self.profile);
                    let runtime = runtime.clone();
                    let queue_runtime = runtime.clone();
                    let reply = store.submit(move |queue| {
                        let result = queue.action(id, &action);
                        let _ = queue_runtime.observe_render_queue(queue.projection());
                        result
                    });
                    cx.spawn(async move |this, cx| {
                        let result = reply.recv().await
                            .unwrap_or_else(|_| Err("Render queue worker stopped".into()));
                        if retry && result.is_ok() {
                            let _ = this.update(cx, |v, cx| v.render_pending(cx));
                        }
                        // It may have been a watcher's video.
                        cx.update(crate::review::sending::resume);
                        runtime.platform_reply(request.id, result.map(|_| Value::Null));
                    }).detach();
                    continue;
                }
                "export.queue.finder" => {
                    let id = request.input["id"].as_u64().unwrap_or(0);
                    let store = crate::render_queue::store(&self.profile);
                    cx.spawn(async move |_, _| {
                        if let Ok(Some(path)) = store.run(move |queue| Ok(queue.completed_path(id))).await {
                            crate::platform::reveal(&path);
                        }
                    }).detach();
                    Ok(Value::Null)
                }
                "export.cancel" => {
                    if let Some(job) = &self.builtins.export_job {
                        // Worker observes the flag and publishes terminal state
                        // only after the child is reaped and cleanup completes.
                        job.cancel.store(true, std::sync::atomic::Ordering::Release);
                    } else {
                        let _ = runtime.observe_export(json!({"phase":"cancelled"}));
                        self.close_export_sheet(cx);
                    }
                    Ok(Value::Null)
                }
                "export.showInFinder" => {
                    if let Some(path) = request.input["path"].as_str() {
                        crate::platform::reveal(std::path::Path::new(path));
                    }
                    Ok(Value::Null)
                }
                "export.reveal" => {
                    self.show_builtin("export", window, cx);
                    Ok(Value::Null)
                }
                "export.dismiss" => {
                    self.close_export_sheet(cx);
                    Ok(Value::Null)
                }
                "activatePanel" => {
                    if let Some(id) = request.input.as_str() {
                        self.host
                            .borrow()
                            .send_command(&format!("panel:show:{id}"), vec![]);
                    }
                    Ok(Value::Null)
                }
                "command" => {
                    let name = request.input["name"].as_str().unwrap_or("");
                    let args = request.input["args"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    self.host.borrow().send_command(name, args);
                    Ok(Value::Null)
                }
                "focus"
                    if request.input.as_str() == Some("settings.search")
                        && self.builtins.settings_chrome.is_some() =>
                {
                    if let Some(chrome) = &self.builtins.settings_chrome {
                        chrome.focus_search();
                        #[cfg(not(target_os = "macos"))]
                        cx.notify();
                    }
                    Ok(Value::Null)
                }
                "list.show" => {
                    if let (Some(list), Some(index)) =
                        (request.input["list"].as_str(), request.input["index"].as_u64())
                        && let Some(view) = self.builtins.views.get(&request.panel)
                    {
                        view.update(cx, |v, cx| v.show_row(list, index as usize, cx));
                    }
                    Ok(Value::Null)
                }
                "focus" => {
                    if let Some(id) = request.input.as_str()
                        && let Some(view) = self.builtins.views.get(&request.panel)
                    {
                        view.update(cx, |v, cx| v.focus_semantic(id, window, cx));
                    }
                    Ok(Value::Null)
                }
                "announce" => {
                    if let Some(message) = request.input.as_str() {
                        crate::v4_native::announce(&self.host.borrow().window, message);
                    }
                    Ok(Value::Null)
                }
                // Aero on Free: Checkout for the plan the backend offers.
                "agent.subscribe" => {
                    self.show_payer(cx);
                    Ok(Value::Null)
                }
                "agent.settings" => {
                    let page = match request.input["section"].as_str() {
                        Some("transcription") => "transcription",
                        Some("account") => "account",
                        _ => "providers",
                    };
                    self.builtins.settings_page = Some(page.into());
                    self.show_builtin("settings", window, cx);
                    Ok(Value::Null)
                }
                "agent.previewAttachment" => {
                    let record = request.input.clone();
                    cx.spawn(async move |this, cx| {
                        let resolved = cx
                            .background_executor()
                            .spawn(async move {
                                if let Some(items) = record["previewItems"].as_array()
                                    && !items.is_empty()
                                {
                                    let requested = record["previewIndex"]
                                        .as_u64()
                                        .map(|n| n as usize)
                                        .unwrap_or(0)
                                        .min(items.len() - 1);
                                    let mut files = Vec::with_capacity(items.len());
                                    let mut index = 0usize;
                                    for (i, item) in items.iter().enumerate() {
                                        let name = item["name"]
                                            .as_str()
                                            .unwrap_or("Attachment")
                                            .to_owned();
                                        match crate::media::attachment_preview_path(item) {
                                            Ok(path) => {
                                                if i == requested {
                                                    index = files.len();
                                                }
                                                files.push((path, name));
                                            }
                                            Err(message) if i == requested => return Err(message),
                                            Err(_) => {}
                                        }
                                    }
                                    Ok((files, index))
                                } else {
                                    let name = record["name"]
                                        .as_str()
                                        .unwrap_or("Attachment")
                                        .to_owned();
                                    let path = crate::media::attachment_preview_path(&record)?;
                                    Ok((vec![(path, name)], 0))
                                }
                            })
                            .await;
                        let _ = this.update(cx, |v, cx| match resolved {
                            Ok((files, index)) => crate::quick_look::show_at(files, index),
                            Err(message) => {
                                v.errors.borrow_mut().tell("Agent", &message);
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                    Ok(Value::Null)
                }
                "agent.attachInput" => {
                    let paths: Vec<std::path::PathBuf> = request.input["paths"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(Into::into)
                        .collect();
                    let project = request.input["project"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let thread = request.input["thread"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let runtime = self.builtins.runtime.clone();
                    // The Project panel's items: the files they play from.
                    let originals = (request.input["media"] == true)
                        .then(|| self.media_base.originals.clone());
                    cx.spawn(async move |this, cx| {
                        let dragged = originals.is_some();
                        let outcome = cx
                            .background_executor()
                            .spawn(async move {
                                let runtime = runtime.ok_or("The Agent panel closed.")?;
                                let records = match originals {
                                    Some(originals) => crate::media::project_attachment_records(
                                        &runtime.project_dropped(),
                                        &originals,
                                    )?,
                                    None => crate::media::attachment_records(&paths)?,
                                };
                                runtime.agent_attach_for(&project, &thread, records)
                            })
                            .await;
                        if dragged {
                            let _ = this.update(cx, |v, cx| {
                                if let Some(view) =
                                    v.builtins.views.get(pm_builtins::PROJECT_PANEL).cloned()
                                {
                                    view.update(cx, |v, cx| v.end_drag(cx));
                                }
                            });
                        }
                        if let Err(message) = outcome {
                            let _ = this.update(cx, |v, cx| {
                                v.errors.borrow_mut().tell("Agent", &message);
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                    Ok(Value::Null)
                }
                "agent.attach" => {
                    let target = pm_shell::os_window(window)
                        .unwrap_or_else(|| self.host.borrow().window.clone());
                    let chosen = crate::platform::attach_paths(&target);
                    let runtime = self.builtins.runtime.clone();
                    cx.spawn(async move |this, cx| {
                        let Ok(paths) = chosen.recv().await else {
                            return;
                        };
                        if paths.is_empty() {
                            return;
                        }
                        // Reading and encoding the files stays off the main thread.
                        let outcome = cx
                            .background_executor()
                            .spawn(async move {
                                let records = crate::media::attachment_records(&paths)?;
                                match runtime {
                                    Some(runtime) => runtime.agent_attach(records),
                                    None => Err("The Agent panel closed.".into()),
                                }
                            })
                            .await;
                        if let Err(message) = outcome {
                            let _ = this.update(cx, |v, cx| {
                                v.errors.borrow_mut().tell("Agent", &message);
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                    Ok(Value::Null)
                }
                "agent.cut" => {
                    self.cut_action(&request.input, cx);
                    Ok(Value::Null)
                }
                "agent.changes" => {
                    self.changes_action(&request.input, cx);
                    Ok(Value::Null)
                }
                "agent.open" => {
                    self.show_builtin("agent", window, cx);
                    Ok(Value::Null)
                }
                "agent.visual" => {
                    let input = &request.input;
                    let dark = self.host.borrow().tokens.scheme == pm_design::Scheme::Dark;
                    let document = pm_agents::visual::document(
                        input["html"].as_str().unwrap_or_default(),
                        dark,
                    );
                    #[cfg(target_os = "linux")]
                    {
                        let [background, foreground, ..] = pm_agents::visual::colours(dark);
                        let reply = pm_compat_host::visual::Reply {
                            id: input["id"].as_str().unwrap_or_default().into(),
                            title: input["title"].as_str().unwrap_or("Visualization").into(),
                            document,
                            height: input["height"].as_f64().unwrap_or(360.),
                            dark,
                            background: background.into(),
                            foreground: foreground.into(),
                        };
                        // Without a sandbox to show it in, it turns into its text.
                        let runtime = runtime.clone();
                        pm_compat_host::visual::show(pm_environment::BUNDLE_ID, &reply, move || {
                            runtime.set_visual_viewer(false)
                        });
                    }
                    #[cfg(target_os = "macos")]
                    {
                        let parent = pm_shell::os_window(window)
                            .unwrap_or_else(|| self.host.borrow().window.clone());
                        let viewer = pm_compat_host::visual::show(
                            Some(&parent),
                            input["id"].as_str().unwrap_or_default(),
                            input["title"].as_str().unwrap_or("Visualization"),
                            &document,
                            input["height"].as_f64().unwrap_or(360.),
                        );
                        // An ordinary window: forward only while Powermove is
                        // active, otherwise behind the other apps (P-CHILD).
                        gpui_macos::child_window::present(&viewer, true);
                    }
                    Ok(Value::Null)
                }
                "agent.copy" => {
                    let text = request.input["text"].as_str().unwrap_or_default();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_owned()));
                    Ok(Value::Null)
                }
                "agent.media" => {
                    // A file or address a reply names. The reply chose the path,
                    // so the file is resolved and checked off the main thread
                    // (a real image, video or sound, never an app or a link to
                    // one) and opened as a document; a web address goes to the
                    // browser only when it is http(s).
                    let input = request.input.clone();
                    let path = input["path"].as_str().unwrap_or_default().to_owned();
                    let reveal = input["reveal"] == true;
                    if input["remote"] == true {
                        if !(pm_services::surfaces::agent_reply::safe_link(&path)
                            && crate::platform::open_url(&path))
                        {
                            self.errors
                                .borrow_mut()
                                .tell("Agent", "That address couldn’t be opened.");
                        }
                    } else {
                        cx.spawn(async move |this, cx| {
                            let folder = reveal && input["folder"] == true;
                            let resolved = cx
                                .background_executor()
                                .spawn(async move {
                                    crate::platform::reply_document(
                                        std::path::Path::new(&path),
                                        folder,
                                        input["parent"].as_str().map(std::path::Path::new),
                                    )
                                })
                                .await;
                            let outcome = match resolved {
                                Ok(file) => {
                                    if reveal {
                                        crate::platform::reveal(&file);
                                        Ok(())
                                    } else if !crate::platform::open_document(&file) {
                                        Err("No app on this Mac opens that file.")
                                    } else {
                                        Ok(())
                                    }
                                }
                                Err(message) => Err(message),
                            };
                            if let Err(message) = outcome {
                                let _ = this.update(cx, |v, cx| {
                                    v.errors.borrow_mut().tell("Agent", message);
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                    }
                    Ok(Value::Null)
                }
                // Escape in the docked composer: it lets go of the keyboard
                // and the editor has it again (Space plays).
                "agent.blur" => {
                    if let Some(view) = self.builtins.views.get("agent").cloned() {
                        view.update(cx, |v, cx| v.blur_semantic("agent-composer-text", cx));
                    }
                    Ok(Value::Null)
                }
                "agent.close" => {
                    // Docked, Close takes it out of the workspace and the
                    // popover opens again (`returns_to_popover`, agent-panel.md §1).
                    if self.builtins.agent_docked {
                        self.host.borrow().send_command("panel:close:agent", vec![]);
                    }
                    self.close_agent(cx);
                    Ok(Value::Null)
                }
                // Pin to Workspace: the popover closes and the panel docks
                // beside Properties, saved with the workspace's layout.
                "agent.pin" => {
                    if let Some(handle) = self.builtins.windows.remove("agent") {
                        let _ = handle.update(cx, |_, w, _| w.remove_window());
                    }
                    self.builtins.agent_parked = false;
                    self.host.borrow().send_command("panel:show:agent", vec![]);
                    self.update_builtins(cx);
                    Ok(Value::Null)
                }
                // Delete Thread asks first, as v1's PM.confirm.
                "agent.delete" => {
                    let thread = request.input["thread"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned();
                    let title = request.input["title"].as_str().unwrap_or("this thread");
                    let detail = if request.input["busy"] == true {
                        "This stops its run and removes the thread’s history. This cannot be undone."
                    } else {
                        "This removes the thread’s history. This cannot be undone."
                    };
                    let detail = if request.input["subthreads"].as_u64().unwrap_or(0) > 0 {
                        format!("{detail} This includes its subthreads.")
                    } else {
                        detail.to_owned()
                    };
                    use crate::alert::{Alert, Button};
                    let rx = Alert::new(
                        format!("Delete “{title}”?"),
                        detail,
                        vec![
                            Button::new("Delete Thread", true).default().destructive(),
                            Button::new("Cancel", false).cancel(),
                        ],
                    )
                    .sheet(&self.host.borrow().window);
                    let runtime = runtime.clone();
                    cx.spawn(async move |this, cx| {
                        if rx.recv().await != Ok(Some(true)) {
                            return;
                        }
                        let outcome = cx
                            .background_executor()
                            .spawn(async move { runtime.agent_delete_thread(&thread) })
                            .await;
                        if let Err(message) = outcome {
                            let _ = this.update(cx, |v, cx| {
                                v.errors.borrow_mut().tell("Agent", &message);
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                    Ok(Value::Null)
                }
                // Full access asks first (language §9), as v1's consent.
                "agent.consent" => {
                    let effect = request.input["effect"].as_u64().unwrap_or_default();
                    use crate::alert::{Alert, Button};
                    // The request comes through the editor's window, never
                    // the popover's: the sheet's window is looked up.
                    let on: pm_shell::OsWindow = consent_window(
                        self.agent_popover_window(cx),
                        pm_shell::os_window(window),
                        self.host.borrow().window.clone(),
                    );
                    let rx = Alert::new(
                        "Give the agent full access?",
                        "It can run commands and edit files anywhere on this Mac without asking. Choose this only for work you trust.",
                        vec![
                            Button::new("Allow Full Access", true).default(),
                            Button::new("Cancel", false).cancel(),
                        ],
                    )
                    .critical()
                    // On the popover itself, as its file picker is: on the
                    // editor it took key from the popover, which closed, and
                    // the person had to open it again to send (PM-507).
                    .sheet(&on);
                    self.builtins.agent_picking = true;
                    let runtime = runtime.clone();
                    cx.spawn(async move |this, cx| {
                        let accepted = rx.recv().await == Ok(Some(true));
                        let _ = this.update(cx, |v, _| v.builtins.agent_picking = false);
                        let _ = cx
                            .background_executor()
                            .spawn(async move { runtime.agent_consent(effect, accepted) })
                            .await;
                    })
                    .detach();
                    Ok(Value::Null)
                }
                "settings.present" => {
                    self.show_builtin("settings", window, cx);
                    Ok(Value::Null)
                }
                "settings.close" => {
                    self.close_settings(cx);
                    Ok(Value::Null)
                }
                // The window's title and sidebar follow `settings.sidebar`.
                "settings.title" => Ok(Value::Null),
                "settings.sidebar" => {
                    self.settings_sidebar(&request.input, cx);
                    Ok(Value::Null)
                }
                // The header's project picker and Show in Finder.
                "settings.project" => {
                    if let Some(id) = request.input.as_str() {
                        self.settings_for_project(id, cx);
                    }
                    Ok(Value::Null)
                }
                "settings.reveal" => {
                    if let Some(path) = self.path.clone() {
                        crate::platform::reveal(&path);
                    }
                    Ok(Value::Null)
                }
                "settings.scroll" => {
                    if let Some(section) = request.input["section"].as_str() {
                        match &mut self.builtins.settings_form {
                            Some(form) => form.reveal(section),
                            None => self.builtins.settings_reveal = Some(section.into()),
                        }
                        #[cfg(not(target_os = "macos"))]
                        cx.notify();
                    }
                    Ok(Value::Null)
                }
                // Rows, or `{items, anchor}` for a menu a button opens.
                "contextMenu" => {
                    let input = &request.input;
                    let options = input.as_array().or_else(|| input["items"].as_array())
                        .cloned().unwrap_or_default();
                    let control = input["anchor"].as_u64().and_then(|id| {
                        self.builtins.views.get(&request.panel)?.read(cx).anchor_bounds(id)
                    });
                    let selected = options.clone();
                    let runtime = runtime.clone();
                    let choose = move |index: Option<usize>, _: &mut App| {
                        let value = index
                            .and_then(|index| crate::v4_native::menu_item(&selected, index))
                            .and_then(|item| item.get("id"))
                            .cloned()
                            .unwrap_or(Value::Null);
                        runtime.platform_reply(request.id, Ok(value));
                    };
                    if let Some(control) = control {
                        // Where there is more room: a dock along the
                        // window's foot opens its menus upward.
                        let place = if control.center().y > window.viewport_size().height / 2. {
                            crate::v4_native::Place::Above(control)
                        } else {
                            crate::v4_native::Place::Below(control)
                        };
                        crate::v4_native::menu_at(window, &options, place, cx, choose);
                    } else if let Some(location) = panel_context_location(&request.panel)
                        && self.extensions_listen()
                    {
                        let at = window.mouse_position();
                        self.extension_rows_menu(
                            vec![(location, json!({"panelId": request.panel}))],
                            &options,
                            (at.x.into(), at.y.into()),
                            Box::new(choose),
                            cx,
                        );
                    } else {
                        crate::v4_native::menu(window, &options, cx, choose);
                    }
                    continue;
                }
                "effectMenu" => {
                    let options = crate::v4_native::effect_options(&self.kernel.state());
                    let selected = options.clone();
                    let runtime = runtime.clone();
                    crate::v4_native::menu(window, &options, cx, move |index, _| {
                        runtime.platform_reply(
                            request.id,
                            Ok(index
                                .and_then(|index| crate::v4_native::menu_item(&selected, index))
                                .and_then(|item| item.get("id"))
                                .cloned()
                                .unwrap_or(Value::Null)),
                        );
                    });
                    continue;
                }
                "fontMenu" => {
                    self.font_menu(&runtime, &request, window, cx);
                    continue;
                }
                "partMenu" => {
                    self.part_menu(&runtime, &request, cx);
                    continue;
                }
                "partPick" => {
                    if let Some(layer) = request.input["layer"].as_str() {
                        self.part_pick_mode(layer.to_owned(), cx);
                    }
                    runtime.platform_reply(request.id, Ok(Value::Null));
                    continue;
                }
                "agentMenu" => {
                    self.agent_menu(&runtime, &request, cx);
                    continue;
                }
                // The Project panel's list/grid choice, kept per project in
                // the profile (`Project/view.json`: project id to view):
                // `{view}` saves the open project's; without one, its saved
                // choice, a list until the person chooses.
                "project.view" => {
                    let path = self.profile.join("Project").join("view.json");
                    let project = self.session.as_ref().map(|s| s.project.clone());
                    let view = request.input["view"].as_str().map(str::to_owned);
                    let runtime = runtime.clone();
                    let io = cx
                        .background_executor()
                        .spawn(async move { project_view(&path, project.as_deref(), view) });
                    cx.spawn(async move |this, cx| {
                        let reply = io.await;
                        // Cards and rows both lead with a thumbnail.
                        let _ = this.update(cx, |c, cx| c.show_thumbnails(cx));
                        runtime.platform_reply(request.id, reply.map(Value::from));
                    })
                    .detach();
                    continue;
                }
                "project.menu" => {
                    let options = request.input["entries"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    let runtime = runtime.clone();
                    let choose = move |index: Option<usize>, _: &mut App| {
                        runtime.platform_reply(request.id, Ok(json!(index)));
                    };
                    if request.panel == pm_builtins::PROJECT_PANEL && self.extensions_listen() {
                        let at = window.mouse_position();
                        self.extension_rows_menu(
                            vec![("assets:context", request.input["context"].clone())],
                            &options,
                            (at.x.into(), at.y.into()),
                            Box::new(choose),
                            cx,
                        );
                    } else {
                        crate::v4_native::menu(window, &options, cx, choose);
                    }
                    continue;
                }
                // ---- Layer 5: Workspace Control & Native Dialogs ----------------
                "ext.workspace.openPanel" => {
                    if let Some(id) = request.input["id"].as_str() {
                        self.host
                            .borrow()
                            .send_command(&format!("panel:show:{id}"), vec![]);
                    }
                    Ok(Value::Null)
                }
                "ext.workspace.closePanel" => {
                    if let Some(id) = request.input["id"].as_str() {
                        self.builtins.agent_closed_by_extension |=
                            id == "agent" && self.builtins.open.contains(id);
                        self.host
                            .borrow()
                            .send_command(&format!("panel:close:{id}"), vec![]);
                    }
                    Ok(Value::Null)
                }
                "ext.workspace.focusPanel" => {
                    if let Some(id) = request.input["id"].as_str() {
                        self.host
                            .borrow()
                            .send_command(&format!("panel:activate:{id}"), vec![]);
                    }
                    Ok(Value::Null)
                }
                "ext.workspace.togglePanel" => {
                    if let Some(id) = request.input["id"].as_str() {
                        let cmd = if self.builtins.open.contains(id) {
                            self.builtins.agent_closed_by_extension |= id == "agent";
                            format!("panel:close:{id}")
                        } else {
                            format!("panel:show:{id}")
                        };
                        self.host.borrow().send_command(&cmd, vec![]);
                    }
                    Ok(Value::Null)
                }
                "ext.workspace.getLayout" => Ok(json!({
                    "openPanels": self.builtins.open.iter().cloned().collect::<Vec<_>>(),
                    "shownPanels": self.builtins.shown.iter().cloned().collect::<Vec<_>>(),
                    "contributedPanels": self.extensions.contributed.iter().map(|(id, title)| json!({"id": id, "title": title})).collect::<Vec<_>>(),
                    "tool": self.tool,
                })),
                "ext.workspace.runCommand" => {
                    if let Some(name) = request.input["name"].as_str() {
                        let args = request.input["args"]
                            .as_array()
                            .cloned()
                            .unwrap_or_default();
                        if name == "workspaceSetLayout" {
                            crate::panel_bridge::begin_interface_mod(self, cx);
                            let shell = self.shell.clone();
                            let layout = args.first().cloned().unwrap_or(Value::Null);
                            let runtime = runtime.clone();
                            cx.defer(move |cx| {
                                let result = match shell.and_then(|s| s.upgrade()) {
                                    Some(editor) => {
                                        crate::session::Controller::apply_extension_workspace_layout(
                                            editor, &layout, cx,
                                        )
                                    }
                                    None => Err(anyhow::anyhow!("No editor window is open.")),
                                };
                                runtime.platform_reply(
                                    request.id,
                                    result.map(|()| Value::Null).map_err(|e| e.to_string()),
                                );
                            });
                            continue;
                        } else {
                            self.host.borrow().send_command(name, args);
                            Ok(Value::Null)
                        }
                    } else {
                        Ok(Value::Null)
                    }
                }
                "ext.workspace.notify" => {
                    if let Some(msg) = request.input["message"].as_str() {
                        self.note(msg.to_owned(), cx);
                    }
                    Ok(Value::Null)
                }
                "ext.workspace.setTool" => {
                    let target = request.input["tool"].as_str();
                    let next = match target {
                        None | Some("") => "toolSelect".to_owned(),
                        Some(id) if id.starts_with("tool") || id.starts_with(crate::extensions::V4_TOOL) => {
                            id.to_owned()
                        }
                        Some(id) => format!("{}{}:{id}", crate::extensions::V4_TOOL, request.panel),
                    };
                    self.host.borrow().send_command(&next, vec![]);
                    Ok(Value::Null)
                }
                "ext.dialogs.openFolder" | "ext.dialogs.openFiles"
                | "ext.dialogs.saveFile" | "ext.dialogs.confirm" | "ext.dialogs.alert" => {
                    let runtime = runtime.clone();
                    let req_id = request.id;
                    let spawn_reply = |cx: &mut Context<Self>,
                                       fut: std::pin::Pin<
                        Box<dyn std::future::Future<Output = Value> + 'static>,
                    >| {
                        cx.spawn(async move |_, _| {
                            runtime.platform_reply(req_id, Ok(fut.await));
                        })
                        .detach();
                    };
                    let extensions = || -> Vec<String> {
                        request.input["extensions"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect()
                    };
                    let default_path = || {
                        request.input["defaultPath"]
                            .as_str()
                            .and_then(|p| crate::ext_capabilities::expand_path(p).ok())
                    };
                    match request.operation.as_str() {
                        "ext.dialogs.openFolder" | "ext.dialogs.openFiles" => {
                            let folders_only = request.operation == "ext.dialogs.openFolder";
                            let exts = extensions();
                            let path = default_path();
                            let rx = crate::platform::ext_open_dialog(
                                &self.host.borrow().window,
                                !folders_only,
                                folders_only
                                    || request.input["canChooseDirectories"]
                                        .as_bool()
                                        .unwrap_or(false),
                                request.input["multiple"].as_bool().unwrap_or(!folders_only),
                                request.input["showHidden"].as_bool().unwrap_or(true),
                                &exts,
                                request.input["title"].as_str(),
                                request.input["message"].as_str(),
                                path.as_deref(),
                            );
                            spawn_reply(
                                cx,
                                Box::pin(async move {
                                    match rx.recv().await.ok().flatten() {
                                        Some(paths) => Value::Array(
                                            paths
                                                .into_iter()
                                                .map(|p| json!(p.to_string_lossy()))
                                                .collect(),
                                        ),
                                        None => Value::Null,
                                    }
                                }),
                            );
                        }
                        "ext.dialogs.saveFile" => {
                            let exts = extensions();
                            let path = default_path();
                            let rx = crate::platform::ext_save_dialog(
                                &self.host.borrow().window,
                                request.input["title"].as_str(),
                                request.input["message"].as_str(),
                                path.as_deref(),
                                request.input["defaultName"].as_str(),
                                &exts,
                            );
                            spawn_reply(
                                cx,
                                Box::pin(async move {
                                    rx.recv()
                                        .await
                                        .ok()
                                        .flatten()
                                        .map(|p| json!(p.to_string_lossy()))
                                        .unwrap_or(Value::Null)
                                }),
                            );
                        }
                        "ext.dialogs.confirm" => {
                            use crate::alert::{Alert, Button};
                            let mut confirm_btn = Button::new(
                                request.input["confirmLabel"]
                                    .as_str()
                                    .unwrap_or("OK")
                                    .to_owned(),
                                true,
                            )
                            .default();
                            if request.input["destructive"] == true {
                                confirm_btn = confirm_btn.destructive();
                            }
                            let rx = Alert::new(
                                request.input["title"]
                                    .as_str()
                                    .unwrap_or("Confirm")
                                    .to_owned(),
                                request.input["message"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_owned(),
                                vec![
                                    confirm_btn,
                                    Button::new(
                                        request.input["cancelLabel"]
                                            .as_str()
                                            .unwrap_or("Cancel")
                                            .to_owned(),
                                        false,
                                    )
                                    .cancel(),
                                ],
                            )
                            .sheet(&self.host.borrow().window);
                            spawn_reply(
                                cx,
                                Box::pin(async move { json!(rx.recv().await == Ok(Some(true))) }),
                            );
                        }
                        _ => {
                            use crate::alert::{Alert, Button};
                            let rx = Alert::new(
                                request.input["title"]
                                    .as_str()
                                    .unwrap_or("Powermove")
                                    .to_owned(),
                                request.input["message"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_owned(),
                                vec![Button::new(
                                    request.input["okLabel"].as_str().unwrap_or("OK").to_owned(),
                                    true,
                                )
                                .default()],
                            )
                            .sheet(&self.host.borrow().window);
                            spawn_reply(
                                cx,
                                Box::pin(async move {
                                    let _ = rx.recv().await;
                                    Value::Null
                                }),
                            );
                        }
                    }
                    continue;
                }
                // ---- Layer 6: Clipboard, Media, Shell, FS, Storage, Net ---------
                "ext.clipboard.readText" => {
                    let clip = crate::platform::text_clipboard();
                    clip(None).map(Value::String)
                }
                "ext.clipboard.writeText" => {
                    let clip = crate::platform::text_clipboard();
                    let text = request.input["text"].as_str().unwrap_or_default();
                    clip(Some(text)).map(|_| Value::Null)
                }
                // A message from one extension to the others listening on
                // its channel (`messages.on`): no files, no polling.
                "ext.messages.send" => {
                    let channel = request.input["channel"].as_str().unwrap_or_default();
                    if channel.is_empty() || channel.len() > 128 {
                        Err("A message needs a channel (1–128 characters).".to_owned())
                    } else if request.input["data"].to_string().len() > 1 << 20 {
                        Err("A message is at most 1 MB.".to_owned())
                    } else {
                        runtime.emit_event(
                            &format!("message:{channel}"),
                            &json!({ "data": request.input["data"].clone(), "from": request.panel }),
                        );
                        Ok(Value::Null)
                    }
                }
                "ext.viewer.skim" => {
                    // An extension's timeline skims the viewer as the
                    // built-in one does: the frame at a time, the playhead
                    // left where it is; null lets go.
                    let seconds = request.input["time"].as_f64().filter(|t| t.is_finite() && *t >= 0.);
                    self.skim(seconds, crate::skimming::input());
                    if let Some(wake) = &self.playback_wake {
                        let _ = wake.try_send(());
                    }
                    Ok(Value::Null)
                }
                "ext.viewer.skimming" => Ok(json!({
                    "skimming": self.skimming.on,
                    "audioSkimming": self.skimming.audio,
                })),
                "ext.viewer.setSkimming" => {
                    let on = request.input["skimming"].as_bool().unwrap_or(self.skimming.on);
                    let audio = request.input["audioSkimming"].as_bool().unwrap_or(self.skimming.audio);
                    if (on, audio) != (self.skimming.on, self.skimming.audio) {
                        self.skimming.audio = audio;
                        self.set_skimming(on, cx);
                    }
                    Ok(Value::Null)
                }
                "ext.media.importFiles" => {
                    let paths: Vec<std::path::PathBuf> = request.input["paths"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str())
                        .filter_map(|p| crate::ext_capabilities::expand_path(p).ok())
                        .collect();
                    let folder = request.input["folder"].as_str().map(str::to_owned);
                    let add_to_timeline = request.input["addToTimeline"] == true;
                    let (runtime, id) = (runtime.clone(), request.id);
                    self.import_files_for_panel(
                        paths, folder, add_to_timeline,
                        move |result| runtime.platform_reply(id, result), cx,
                    );
                    continue;
                }
                "ext.exports.start" | "ext.exports.status" | "ext.exports.list"
                | "ext.exports.wait" | "ext.exports.cancel" => {
                    let runtime = runtime.clone();
                    let (id, panel, operation) = (request.id, request.panel.clone(), request.operation.clone());
                    self.extension_export(
                        &panel, &operation, request.input,
                        move |result| runtime.platform_reply(id, result), cx,
                    );
                    continue;
                }
                "ext.shell.revealInFinder" => {
                    crate::ext_capabilities::expand_path(
                        request.input["path"].as_str().unwrap_or_default(),
                    )
                    .map(|path| {
                        crate::platform::reveal(&path);
                        Value::Null
                    })
                }
                "ext.shell.openPath" => {
                    crate::ext_capabilities::expand_path(
                        request.input["path"].as_str().unwrap_or_default(),
                    )
                    .map(|path| json!(crate::platform::open_document(&path)))
                }
                "ext.shell.openUrl" => {
                    let url = request.input["url"].as_str().unwrap_or_default();
                    match url::Url::parse(url) {
                        Ok(parsed) if matches!(parsed.scheme(), "http" | "https") => {
                            Ok(json!(crate::platform::open_url(url)))
                        }
                        Ok(_) => Err("shell.openUrl only supports http:// and https:// URLs".into()),
                        Err(e) => Err(format!("Invalid URL: {e}")),
                    }
                }
                op if op.starts_with("ext.fs.")
                    || op.starts_with("ext.storage.")
                    || op == "ext.net.fetch"
                    || op == "ext.shell.exec" =>
                {
                    let profile = self.profile.clone();
                    // An extension that isn't the Library's of its id keeps
                    // values of its own.
                    let own = (self.extensions.host.as_ref())
                        .and_then(|host| host.storage_name(&request.panel));
                    let operation = request.operation.clone();
                    let input = request.input.clone();
                    // A Store extension's fetch keeps v1–3's network rules.
                    let public = op == "ext.net.fetch" && runtime.is_confined(&request.panel);
                    let owner = match own {
                        Some(_) => None,
                        None => crate::ext_capabilities::StorageOwner::of(&self.kernel, &request.panel),
                    };
                    let panel = own.unwrap_or_else(|| request.panel.clone());
                    let runtime = runtime.clone();
                    cx.spawn(async move |_, cx| {
                        let reply = cx
                            .background_executor()
                            .spawn(async move {
                                if public {
                                    return crate::ext_capabilities::run_public_fetch(&input);
                                }
                                crate::ext_capabilities::run_worker_op(
                                    &profile, &panel, owner.as_ref(), &operation, &input,
                                )
                            })
                            .await;
                        runtime.platform_reply(request.id, reply);
                    })
                    .detach();
                    continue;
                }
                op if is_control_plane_ext_op(op) => {
                    let tracks_mod = crate::panel_bridge::is_interface_mutation(op);
                    if tracks_mod {
                        crate::panel_bridge::begin_interface_mod(self, cx);
                    }
                    // The window reads the controller for its panels: it can
                    // only be asked once this update is over.
                    if is_shell_op(op) {
                        let (controller, runtime) = (cx.entity(), runtime.clone());
                        cx.defer(move |cx| {
                            let result = shell_ext_request(&controller, &request.operation, &request.input, cx);
                            if tracks_mod {
                                controller.update(cx, crate::panel_bridge::refresh_interface_mod);
                            }
                            runtime.platform_reply(request.id, result);
                        });
                        continue;
                    }
                    let result = self.handle_control_plane_ext_request(op, &request.input, cx);
                    if tracks_mod {
                        crate::panel_bridge::refresh_interface_mod(self, cx);
                    }
                    result
                }
                _ => Err(format!("Native service unavailable: {}", request.operation)),
            };
            runtime.platform_reply(request.id, result);
        }
    }

    /// Dispatches v4 extension host bridge calls (`ext.tools.*`, `ext.workspace.*`,
    /// `ext.layout.*`, `ext.theme.*`, `ext.chrome.*`, `ext.keymap.*`, `ext.panels.*`)
    /// to live Wave 2B/3B state & shell control plane APIs.
    pub(crate) fn handle_control_plane_ext_request(
        &mut self,
        operation: &str,
        input: &Value,
        cx: &mut Context<Self>,
    ) -> Result<Value, String> {
        match operation {
            // ---- Tools & Pre-Placement Tool Defaults ------------------------
            "ext.tools.getState" => Ok(self.current_tool_state_json()),
            "ext.tools.getDefaults" => {
                let defaults = serde_json::to_value(self.current_tool_defaults())
                    .map_err(|e| e.to_string())?;
                if let Some(kind) = input
                    .get("tool")
                    .or_else(|| input.get("toolKind"))
                    .or_else(|| input.get("kind"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    let canonical = crate::session::canonical_tool_name(kind);
                    Ok(defaults.get(&canonical).cloned().unwrap_or_else(|| json!({})))
                } else {
                    Ok(defaults)
                }
            }
            "ext.tools.setDefaults" => {
                let kind = input
                    .get("tool")
                    .or_else(|| input.get("toolKind"))
                    .or_else(|| input.get("kind"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
                    .unwrap_or_else(|| crate::session::canonical_tool_name(&self.tool));
                let patch = input
                    .get("patch")
                    .or_else(|| input.get("defaults"))
                    .unwrap_or(input);
                self.set_tool_defaults(&kind, patch, cx)
            }
            "ext.tools.set" | "ext.tools.setTool" => {
                if let Some(shape) = input
                    .get("shapeVariant")
                    .or_else(|| input.get("toolShape"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    self.shape_variant = shape.to_owned();
                    self.host.borrow_mut().set_shape_variant(shape);
                    if let Some(shell) = self.shell.as_ref().and_then(|s| s.upgrade()) {
                        let shape_owned = shape.to_owned();
                        shell.update(cx, |editor, cx| {
                            let mut plane = editor.control_plane();
                            plane.active_shape_variant = shape_owned;
                            let _ = editor.apply_control_plane(&plane, cx);
                        });
                    }
                }
                if let Some(raw_tool) = input.get("tool").and_then(Value::as_str) {
                    let cmd = match raw_tool {
                        "" | "select" => "toolSelect".to_owned(),
                        "pen" => "toolPen".to_owned(),
                        "text" => "toolText".to_owned(),
                        "comment" => "toolComment".to_owned(),
                        "shape" => "toolShape".to_owned(),
                        "camera" => "toolCamera".to_owned(),
                        "hand" => "toolHand".to_owned(),
                        "zoom" => "toolZoom".to_owned(),
                        "crop" => "toolCrop".to_owned(),
                        "eyedropper" => "toolEyedropper".to_owned(),
                        "anchor" => "toolAnchor".to_owned(),
                        other => other.to_owned(),
                    };
                    if cmd.starts_with(crate::extensions::V4_TOOL) {
                        self.host.borrow().send_command(&cmd, vec![]);
                    } else if cmd.starts_with("tool") {
                        self.tool = cmd.clone();
                        self.host.borrow().send_command(&cmd, vec![]);
                        self.sync_tool_state_to_ui(cx);
                    } else {
                        return Err(format!("Unknown tool: {raw_tool}"));
                    }
                } else {
                    self.sync_tool_state_to_ui(cx);
                }
                Ok(self.current_tool_state_json())
            }

            // ---- Panels & Inline Slots --------------------------------------
            "ext.panels.listRegistered" => Ok(self.list_registered_panels(cx)),
            "ext.panels.replace" => {
                let builtin_id = input
                    .get("builtinId")
                    .or_else(|| input.get("builtin"))
                    .or_else(|| input.get("target"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Missing builtinId".to_owned())?;
                let replacement_id = input
                    .get("replacementId")
                    .or_else(|| input.get("replacement"))
                    .or_else(|| input.get("panelId"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Missing replacementId".to_owned())?;
                self.replace_builtin_panel(builtin_id, replacement_id, cx)
            }
            "ext.panels.restore" => {
                let builtin_id = input
                    .get("builtinId")
                    .or_else(|| input.get("builtin"))
                    .or_else(|| input.get("id"))
                    .and_then(Value::as_str)
                    .ok_or_else(|| "Missing builtinId".to_owned())?;
                self.restore_builtin_panel(builtin_id, cx)
            }
            "ext.panels.slots" => Ok(json!({
                "slots": self.active_slots(),
                "inspectorSections": self.active_inspector_section_slots(),
            })),

            _ => Err(format!("Native service unavailable: {operation}")),
        }
    }
}

/// The operations the controller answers itself; the window's shell answers
/// the others ([`shell_ext_request`]).
fn is_shell_op(operation: &str) -> bool {
    !operation.starts_with("ext.tools.") && !operation.starts_with("ext.panels.")
}

/// Runs a layout, workspace, look, chrome or key operation on the window.
/// Never called from inside an update of the controller: the shell reads it.
pub(crate) fn shell_ext_request(
    controller: &Entity<Controller>,
    operation: &str,
    input: &Value,
    cx: &mut App,
) -> Result<Value, String> {
    let shell = controller.read(cx).shell_entity()?;
    let (out, keymap) = run_ext_editor_control_plane(&shell, operation, input, cx)?;
    controller.update(cx, |c, cx| {
        if let Some(km) = keymap {
            c.persist_keymap_to_kernel(&km, cx);
        }
        if out.mutated {
            if sets_project_timeline(operation, &out) {
                c.persist_timeline_chrome(&shell, cx);
            }
            c.sync_from_shell(&shell, cx);
        }
    });
    if out.strings_changed {
        cx.refresh_windows();
    }
    Ok(out.value)
}

#[cfg(test)]
mod extension_edit_tests {
    use super::{run_ext_editor_control_plane, sets_project_timeline};
    use serde_json::{Value, json};

    #[test]
    fn the_layers_and_tracks_switch_shows_unless_an_interface_hides_it() {
        use pm_shell::control_plane::TimelineChromeOverride;
        let hidden = |show_mode_switch| {
            let look = TimelineChromeOverride { show_mode_switch, ..Default::default() };
            super::Controller::apply_timeline_chrome_to_controls(&Default::default(), &look)
                .controls
                .get("timeline:mode")
                .is_some_and(|c| c.hidden == Some(true))
        };
        assert!(!hidden(None) && hidden(Some(false)) && !hidden(Some(true)));
        assert_eq!(TimelineChromeOverride::default().to_camel_json()["showModeSwitch"], true);
    }

    #[gpui::test]
    fn extension_edits_touch_only_the_state_they_name(cx: &mut gpui::TestAppContext) {
        use pm_shell::view::Editor;
        let (editor, _) = cx.add_window_view(|_, cx| {
            Editor::new(crate::v4_view_tests::tokens(), None, cx)
        });
        let mut run = |op: &str, input: Value| {
            cx.update(|cx| run_ext_editor_control_plane(&editor, op, &input, cx))
                .map(|(out, _)| sets_project_timeline(op, &out))
                .unwrap_or_else(|e| panic!("{op}: {e}"))
        };
        // A key binding or a toolbar edit never rewrites the project's timeline look.
        assert!(!run("ext.keymap.bind", json!({"command": "toolText", "keys": ["cmd+shift+9"]})));
        assert!(!run("ext.keymap.setPreset", json!({"preset": "premiere-pro"})));
        assert!(!run("ext.chrome.toolbar", json!({"hidden": ["share"]})));
        assert!(!run("ext.chrome.panelHeaders", json!({"panelId": "timeline", "title": "Tracks"})));
        assert!(!run("ext.chrome.statusBar", json!({"visible": false})));
        assert!(run("ext.layout.set", json!({"spec": {"fullWidthBottom": true}})));
        assert!(run("ext.theme.setMode", json!({"mode": "dark"})));

        editor.update(cx, |e, _| {
            e.suspended_mods.insert("mod.theme".into(), json!({}));
            e.studio_name = Some("Mine".into());
        });
        cx.update(|cx| {
            run_ext_editor_control_plane(&editor, "ext.workspace.applyPreset", &json!({"presetId": "after-effects"}), cx)
        })
        .unwrap();
        editor.read_with(cx, |e, _| {
            assert!(e.suspended_mods.is_empty(), "a preset is a fresh start");
            assert_eq!(e.studio_name, None);
        });
    }
}

#[cfg(test)]
pub(crate) fn dispatch_ext_editor_control_plane(
    shell: &Entity<pm_shell::view::Editor>,
    operation: &str,
    input: &Value,
    cx: &mut App,
) -> Result<Value, String> {
    run_ext_editor_control_plane(shell, operation, input, cx).map(|(out, _)| out.value)
}

/// Whether the project's saved timeline look follows the window's after
/// `operation`: chrome and key edits leave it alone unless they set it.
fn sets_project_timeline(
    operation: &str,
    out: &pm_shell::control_plane::ExecuteOutput,
) -> bool {
    out.timeline_chrome_changed
        || !(out.chrome_only || operation.starts_with("ext.keymap."))
}

fn run_ext_editor_control_plane(
    shell: &Entity<pm_shell::view::Editor>,
    operation: &str,
    input: &Value,
    cx: &mut App,
) -> Result<(pm_shell::control_plane::ExecuteOutput, Option<pm_shell::keymap::Keymap>), String> {
    if !pm_shell::control_plane::EditorControlPlane::handles_op(operation) {
        return Err(format!("Native service unavailable: {operation}"));
    }
    shell.update(cx, |editor, cx| {
        let mut plane = editor.control_plane();
        let ctx = editor.execute_context(cx);
        let out = plane.execute(
            operation,
            input,
            &ctx,
            pm_shell::control_plane::HostProfile::EXTENSION,
        )?;
        let changed_km = out.keymap_changed.then(|| plane.keymap.clone());
        editor.apply_executed(&out, &plane, cx)?;
        if operation == "ext.workspace.applyPreset" {
            // A preset is a fresh start: nothing turned off comes back.
            editor.suspended_mods.clear();
            editor.studio_name = None;
            editor.persist_interface_mod();
        }
        Ok((out, changed_km))
    })
}

impl Controller {
    fn shell_entity(&self) -> Result<Entity<pm_shell::view::Editor>, String> {
        self.shell
            .as_ref()
            .and_then(|s| s.upgrade())
            .ok_or_else(|| "Shell editor is unavailable".to_owned())
    }

    fn apply_timeline_chrome_to_controls(
        base: &pm_design::ControlStyleRegistry,
        tl: &pm_shell::control_plane::TimelineChromeOverride,
    ) -> pm_design::ControlStyleRegistry {
        let mut out = base.clone();
        let hide = |reg: &mut pm_design::ControlStyleRegistry, target: &str| {
            reg.controls
                .entry(target.to_owned())
                .or_default()
                .hidden = Some(true);
        };
        if tl.show_transport == Some(false) {
            hide(&mut out, "timeline:play");
        }
        if tl.show_timecode == Some(false) {
            hide(&mut out, "timeline:time");
        }
        if tl.show_graph_toggle == Some(false) {
            hide(&mut out, "timeline:graph-options");
        }
        if tl.show_mode_switch == Some(false) {
            hide(&mut out, "timeline:mode");
        }
        if tl.show_comp_tabs == Some(false) {
            hide(&mut out, "timeline:tabs");
        }
        if tl.show_empty_prompt == Some(false) {
            hide(&mut out, "timeline:empty");
        }
        let hide_header_col = tl.show_headers == Some(false)
            || tl.gutter_width.is_some_and(|w| w <= 0.5);
        if hide_header_col
            || (tl.show_transport == Some(false) && tl.show_timecode == Some(false))
        {
            hide(&mut out, "timeline:head");
            hide(&mut out, "timeline:time");
            hide(&mut out, "timeline:play");
        }
        if hide_header_col {
            hide(&mut out, "timeline:graph-options");
            hide(&mut out, "timeline:outline");
            hide(&mut out, "timeline:tracks");
            hide(&mut out, "timeline:column-headers");
        }
        out
    }

    pub(crate) fn sync_surface_control_styles(
        &mut self,
        tokens: &pm_design::Tokens,
        controls: &pm_design::ControlStyleRegistry,
        cx: &mut App,
    ) {
        self.builtins.controls = controls.clone();
        let tl = self.builtins.timeline_chrome.clone();
        let show_footer = tl.show_footer.unwrap_or(false);
        let show_zoom = tl.show_zoom_slider.unwrap_or(true);
        let timeline_tokens = self.timeline_panel_tokens();
        let timeline_controls = Self::apply_timeline_chrome_to_controls(controls, &tl);
        let band = column_header_band(&tl.to_camel_json());
        if let Some(timeline) = &self.builtins.timeline {
            timeline.update(cx, |ts, cx| {
                ts.header_band = band;
                ts.set_tokens(timeline_tokens.clone(), cx);
                ts.set_control_styles(timeline_controls.clone(), cx);
                ts.set_footer_visibility(show_footer, show_zoom, cx);
            });
        }
        if let Some(wake) = &self.playback_wake {
            let _ = wake.try_send(());
        }
        for (id, view) in &self.builtins.views {
            let (view_tokens, view_controls) = if id == "timeline" {
                (timeline_tokens.clone(), &timeline_controls)
            } else {
                (tokens.panel(id), controls)
            };
            let hidden = self.builtins.hidden_panel_headers.contains(id)
                || pm_shell::view::panel_header_hidden(&self.extensions.v4_header_mods, id);
            view.update(cx, |v, cx| {
                if *v.tokens() != view_tokens || v.controls() != view_controls {
                    v.retheme_with_controls(view_tokens, view_controls.clone(), cx);
                }
                v.set_header_hidden_deferred(hidden, cx);
            });
        }
        for view in self.builtins.slots.values() {
            view.update(cx, |v, cx| {
                if v.tokens() != tokens || v.controls() != controls {
                    v.retheme_with_controls(tokens.clone(), controls.clone(), cx);
                }
            });
        }
    }

    pub(crate) fn sync_hydrated_shell(
        &mut self,
        next_tokens: pm_design::Tokens,
        next_controls: pm_design::ControlStyleRegistry,
        next_timeline_chrome: pm_shell::control_plane::TimelineChromeOverride,
        next_interface_mods: Value,
        next_hidden_panel_headers: std::collections::BTreeSet<String>,
        cx: &mut Context<Self>,
    ) {
        // The timeline's columns and their headers show from this window
        // (the panel reads the rest of its chrome from these tokens).
        if let Some(runtime) = &self.builtins.runtime {
            let mut window = serde_json::Map::new();
            if let Some(columns) = &next_timeline_chrome.effective_columns() {
                window.insert("columns".into(), json!(columns));
                window.insert(
                    "showColumnHeaders".into(),
                    json!(next_timeline_chrome.show_column_headers.unwrap_or(false)),
                );
            }
            if let Some(grid) = &next_timeline_chrome.beat_grid {
                window.insert("beatGrid".into(), json!(grid));
            }
            if next_timeline_chrome.linked_audio == Some(true) {
                window.insert("linkedAudio".into(), json!(true));
            }
            if next_timeline_chrome.ruler_timecode == Some(true) {
                window.insert("rulerTimecode".into(), json!(true));
            }
            if let Some(style) = &next_timeline_chrome.track_headers {
                window.insert("trackHeaders".into(), json!(style));
            }
            runtime.show_interface_timeline(!next_timeline_chrome.is_empty());
            runtime.set_window_timeline_chrome(&Value::Object(window));
        }
        self.builtins.timeline_chrome = next_timeline_chrome;
        let interfaces = self.listed_interfaces(next_interface_mods);
        if crate::interface_library::looks_changed(&self.builtins.interface_mods, &interfaces) {
            self.picture_interface(crate::interface_library::SETTLED, cx);
        }
        self.builtins.interface_mods = interfaces;
        self.builtins.hidden_panel_headers = next_hidden_panel_headers;
        self.host.borrow_mut().tokens = next_tokens.clone();
        self.sync_extension_control_styles(&next_controls);
        self.sync_surface_control_styles(&next_tokens, &next_controls, cx);
        self.sync_extension_custom_css();
        self.update_builtins(cx);
        cx.notify();
    }

    /// The project's workspace takes the timeline chrome the window shows.
    fn persist_timeline_chrome(
        &self,
        shell: &Entity<pm_shell::view::Editor>,
        cx: &mut Context<Self>,
    ) {
        let timeline = shell.read_with(cx, |editor, _| {
            let timeline = &editor.chrome.timeline;
            if timeline.is_empty() { Value::Null } else { timeline.to_camel_json() }
        });
        if let Ok(write) = crate::panel_bridge::write_kernel_timeline_chrome(self, &timeline, cx) {
            write.detach();
        }
    }

    /// The panels take the look, control styles and chrome the window shows.
    pub(crate) fn sync_from_shell(
        &mut self,
        shell: &Entity<pm_shell::view::Editor>,
        cx: &mut Context<Self>,
    ) {
        let (tokens, controls, interface_mods, timeline_chrome, hidden_panel_headers) =
            shell.read_with(cx, |editor, _| {
                (
                    editor.tokens.clone(),
                    editor.controls.clone(),
                    editor.interface_mods_fact(),
                    editor.displayed_timeline(),
                    editor.hidden_panel_headers(),
                )
            });
        self.sync_hydrated_shell(
            tokens,
            controls,
            timeline_chrome,
            interface_mods,
            hidden_panel_headers,
            cx,
        );
    }

    pub(crate) fn sync_shell_after_control_plane(
        &mut self,
        shell: &Entity<pm_shell::view::Editor>,
        cx: &mut Context<Self>,
    ) {
        self.persist_timeline_chrome(shell, cx);
        self.sync_from_shell(shell, cx);
    }

    fn persist_keymap_to_kernel(
        &mut self,
        map: &pm_shell::keymap::Keymap,
        cx: &mut Context<Self>,
    ) {
        let Ok(value) = pm_model::json::parse(&pm_shell::keymap::to_value(map).to_string()) else {
            return;
        };
        let pending = self
            .kernel
            .state_transaction(pm_kernel::state::StateTransaction {
                ops: vec![pm_kernel::state::StateOp::Setting {
                    key: "keymap".into(),
                    value: Some(value),
                }],
                ..Default::default()
            });
        cx.spawn(async move |this, cx| {
            let _ = pending.await;
            let _ = this.update(cx, |c, cx| {
                c.sync_keymap();
                c.update_builtins(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

pub(crate) fn is_control_plane_ext_op(op: &str) -> bool {
    op.starts_with("ext.tools.")
        || op.starts_with("ext.workspace.")
        || op.starts_with("ext.layout.")
        || op.starts_with("ext.theme.")
        || op.starts_with("ext.chrome.")
        || op.starts_with("ext.keymap.")
        || op.starts_with("ext.panels.")
        || op.starts_with("ext.controls.")
}

#[cfg(test)]
pub(crate) fn parse_toolbar_override(
    input: &Value,
) -> Result<pm_shell::control_plane::ToolbarOverride, String> {
    let mut plane = pm_shell::control_plane::EditorControlPlane::default();
    plane.execute(
        "ext.chrome.toolbar.set",
        input,
        &pm_shell::control_plane::ExecuteContext::default(),
        pm_shell::control_plane::HostProfile::EXTENSION,
    )?;
    Ok(plane.chrome.toolbar)
}

impl Controller {
    /// The highest zoom the display can show this composition at.
    pub(crate) fn zoom_limit(&self) -> f64 {
        self.host.borrow().viewer_zoom_limit(self.dimensions)
    }
    /// One Zoom In or Zoom Out step from what is on screen.
    /// Zooms from the keyboard or a menu: about the point under the pointer
    /// when it is over the viewer, else about the viewer's middle. With
    /// `to`, to that zoom (100 %, 200 %); else by `factor`.
    pub(crate) fn step_zoom(
        &mut self,
        factor: f64,
        to: Option<f64>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let center = self.viewer_center();
        let over = self
            .builtins
            .gizmos
            .as_ref()
            .is_some_and(|g| g.read(cx).pointer_over(window));
        let at = if over {
            window.mouse_position()
        } else {
            center
        };
        let current = self.view.scale.get();
        let factor = to.map_or(factor, |to| to / current.max(f64::MIN_POSITIVE));
        let limit = self.zoom_limit();
        self.view
            .navigate(crate::gizmo::Navigate::Zoom { factor, at }, center, limit);
        self.write_view(None, cx);
    }
    /// Writes the placement now or after `after`, replacing any write not yet
    /// made. It stays local until the kernel has taken it.
    pub(crate) fn write_view(
        &mut self,
        after: Option<std::time::Duration>,
        cx: &mut Context<Self>,
    ) {
        self.host.borrow_mut().defer_viewer_raster(after.is_some());
        if let Some(host) = &self.extensions.host
            && !flip::is_on(self)
        {
            host.shell_state(serde_json::json!({
                "zoom": self.view.zoom.unwrap_or(1.),
                "fit": self.view.zoom.is_none(),
                "pan": self.view.pan,
            }));
        }
        self.sync_viewer_stage();
        self.view_write = Some(cx.spawn(async move |this, cx| {
            if let Some(after) = after {
                cx.background_executor().timer(after).await;
            }
            let Ok(pending) = this.update(cx, |v, cx| {
                if after.is_some() {
                    v.redraw_at_zoom();
                }
                v.host.borrow_mut().defer_viewer_raster(false);
                cx.notify();
                // How a watcher's video is looked at is nobody's to keep.
                if flip::is_on(v) {
                    v.update_view_builtins(cx);
                    return None;
                }
                v.write_ui()
            }) else {
                return;
            };
            if let Some(pending) = pending {
                let _ = pending.await;
            }
            let _ = this.update(cx, |v, cx| {
                v.view.written();
                v.refresh(cx);
            });
        }));
    }
    /// Zooms or pans the picture that is looked at.
    pub(crate) fn navigate(&mut self, change: crate::gizmo::Navigate, cx: &mut Context<Self>) {
        let limit = self.zoom_limit();
        let center = self.viewer_center();
        self.view.navigate(change, center, limit);
        self.write_view(Some(crate::gizmo::NAVIGATION_IDLE), cx);
        let needs_refresh = {
            let mut host = self.host.borrow_mut();
            host.viewer_transform(self.dimensions, Some(self.view.scale.get()), self.view.shown_pan());
            host.place_cached_viewer()
        };
        if needs_refresh {
            self.redraw_at_zoom();
        }
        cx.notify();
    }
    /// Has the picture that is looked at drawn for the zoom it has now, in a
    /// layer that takes over once that is there.
    fn redraw_at_zoom(&mut self) {
        let Some(viewer) = flip::viewer(self).cloned() else { return };
        #[cfg(not(target_os = "macos"))]
        {
            let host = self.host.borrow();
            let crop = host.viewer_crop.get().map(|[x, y, canvas_width, canvas_height]| pm_engine_service::Crop { x, y, canvas_width, canvas_height });
            let _ = (viewer, crop);
        }
        #[cfg(target_os = "macos")]
        self.redraw_in_a_new_layer(viewer);
    }
    #[cfg(target_os = "macos")]
    fn redraw_in_a_new_layer(&mut self, viewer: pm_engine_service::Viewer) {
        let layer = metal::MetalLayer::new();
        let old = self.host.borrow().viewer_layer();
        if pm_engine_service::layers::configure_layer(objc2::MainThreadMarker::new().unwrap(), &layer, &old.device()).is_ok()
            && self.host.borrow_mut().stage_viewer_raster(layer.clone())
        {
            let surround = self.host.borrow().tokens.viewer_surround();
            self.agent_glow.back(&layer, surround);
            let crop = self.host.borrow().viewer_crop.get().map(|[x, y, canvas_width, canvas_height]| pm_engine_service::Crop { x, y, canvas_width, canvas_height });
            let _ = viewer.retarget(layer, crop);
            self.builtins.frame_outline = Default::default();
        }
    }
    /// The viewer slot's centre, window points.
    fn viewer_center(&self) -> Point<Pixels> {
        self.host
            .borrow()
            .viewer_rect
            .get()
            .map_or(Point::default(), |r| {
                point(px(r.x + r.w / 2.), px(r.y + r.h / 2.))
            })
    }
}
impl Controller {
    pub(crate) fn audio_gain_preview(&self, message: pm_engine_service::audio::GainPreview) {
        if let Some(viewer) = &self.viewer {
            viewer.audio_gain_preview(message.clone());
        }
        if let Some(popout) = &self.popout
            && let Some(viewer) = &*popout.viewer.borrow()
        {
            viewer.audio_gain_preview(message);
        }
    }
}

struct ControllerDelegate(WeakEntity<Controller>);
/// Recognizes timeline status/error lines that describe an interaction blocked
/// or partially skipped by a locked layer so we can also raise the floating popup.
fn is_locked_status(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("locked layer")
        || lower.contains("locked group")
        || lower.contains("layer is locked")
        || lower.contains("locked.")
}

impl crate::timeline_surface::Delegate for ControllerDelegate {
    fn review_action(&self, action: serde_json::Value, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| v.review_action(&action, cx));
    }
    fn timing_preview(&self, snapshot: Option<pm_kernel::Snapshot>, cx: &mut App) {
        let _ = self.0.update(cx, |v, _| {
            if let Some(viewer) = &v.viewer {
                let _ = viewer.transient_snapshot(snapshot.clone());
            }
            if let Some(popout) = &v.popout {
                if let Some(viewer) = &*popout.viewer.borrow() {
                    let _ = viewer.transient_snapshot(snapshot);
                }
            }
        });
    }

    fn audio_gain_preview(&self, message: pm_engine_service::audio::GainPreview, cx: &mut App) {
        if let Some(controller) = self.0.upgrade() {
            controller.read(cx).audio_gain_preview(message);
        }
    }

    fn audio_peaks(&self, cx: &App) -> Option<([f64; 2], i64, bool)> {
        let controller = self.0.upgrade()?;
        let v = controller.read(cx);
        let status = v.viewer.as_ref()?.status();
        let levels = status.levels.as_ref()?;
        let playing = status.clock.is_some_and(|c| c.state == pm_protocol::clock::TransportState::Playing);
        Some((std::array::from_fn(|i| levels.master.peak.get(i).or(levels.master.peak.first()).copied().unwrap_or(0.) as f64), levels.media_time.get(), playing))
    }
    fn time(&self, cx: &App) -> f64 {
        self.0.upgrade().map_or(0., |c| c.read(cx).time())
    }
    fn drop_media(&self, drop: crate::timeline_surface::MediaDrop, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| v.drop_media(drop, cx));
    }
    fn drop_effect(&self, drop: crate::timeline_surface::EffectDrop, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| v.drop_effect(drop, cx));
    }
    fn skim(&self, seconds: Option<f64>, cx: &mut App) {
        let input = crate::skimming::input();
        let _ = self.0.update(cx, |v, _| {
            v.skim(seconds, input);
            // The skimmer is drawn with the playhead: place it again.
            if let Some(wake) = &v.playback_wake {
                let _ = wake.try_send(());
            }
        });
    }
    fn skimming(&self, cx: &App) -> bool {
        crate::skimming::on(&self.0, cx)
    }
    fn hover_layer(&self, layer: Option<String>, cx: &mut App) {
        let gizmos = self
            .0
            .upgrade()
            .and_then(|c| c.read(cx).builtins.gizmos.clone());
        if let Some(gizmos) = gizmos {
            gizmos.update(cx, |g, cx| g.timeline_hover(layer, cx));
        }
    }
    fn look_at(&self, layer: Option<String>, cx: &mut App) {
        let gizmos = self.0.upgrade().and_then(|c| c.read(cx).builtins.gizmos.clone());
        if let Some(gizmos) = gizmos {
            gizmos.update(cx, |g, cx| g.look_at(layer, cx));
        }
    }
    fn hold_picture(&self, seconds: Option<f64>, cx: &App) {
        let Some(controller) = self.0.upgrade() else { return };
        match seconds {
            Some(seconds) => controller.read(cx).hold_picture(seconds),
            None => controller.read(cx).gizmo_lock.let_go(),
        }
    }
    fn pictured(&self, seconds: f64, cx: &App) -> bool {
        self.0.upgrade().is_none_or(|c| c.read(cx).pictured(seconds))
    }
    fn scrubbing(&self, on: bool, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| {
            v.builtins.scrubbing = on;
            if !on {
                // The panels hear where the scrub left the time.
                v.finish_scrub();
                v.tick_builtins(cx);
            }
        });
    }
    fn covered(&self, at: gpui::Point<gpui::Pixels>, cx: &App) -> bool {
        self.0
            .upgrade()
            .and_then(|c| c.read(cx).builtins.natives.cover())
            .is_some_and(|cover| cover.contains(&at))
    }
    fn skimmer_shown(&self, cx: &App) -> bool {
        self.0
            .upgrade()
            .is_some_and(|c| c.read(cx).skimming.at.is_some())
    }
    fn seek(&self, seconds: f64, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| {
            v.seek(seconds);
            v.tick_builtins(cx);
        });
    }
    fn effect(&self, effect: pm_panel_timeline::HostEffect, cx: &mut App) {
        use pm_panel_timeline::HostEffect as E;
        let _ = self.0.update(cx, |v, cx| match effect {
            E::Status(message) => {
                if is_locked_status(&message) {
                    v.show_locked_status_toast(message, cx);
                } else {
                    v.note(message, cx);
                }
            }
            E::LockedStrip {
                layer,
                document,
                composition,
                trim,
                message,
            } => {
                let message = message.unwrap_or_else(|| {
                    if trim {
                        "1 locked layer didn't trim".into()
                    } else {
                        "1 locked layer didn't move".into()
                    }
                });
                v.show_locked_toast(vec![layer], document, composition, message, cx);
            }
            E::Seek(time) => v.seek(time),
            // The empty composition's buttons: the app's own commands.
            E::Run(name) => v.host.borrow().send_command(&name, vec![]),
            // Import… from the timeline: File › Import…, at the playhead.
            E::Import { .. } => v.host.borrow().send_command("import", vec![]),
            E::TogglePlayback => v.host.borrow().send_command("play", vec![]),
            E::FrameComposition => v.host.borrow().send_command("viewer.fit", vec![]),
            E::OpenComposition(id) => v.open_builtin_composition(&id, cx),
            E::FocusGroup(group) => v.focus_builtin_group(group, true, cx),
            E::CopyKeys(tracks) => {
                crate::layer_commands::set_clipboard(crate::layer_commands::Clipboard::Keys(tracks));
                let text = "Powermove keyframes".to_owned();
                #[cfg(target_os = "linux")]
                let text = crate::platform::layer_text(text);
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            }
            // The keyframe sheets on the keys the right-click was on.
            E::EditKeyValues(keys) => {
                v.keyframe_sheet_for(crate::keyframe_sheets::Kind::Value, keys, cx)
            }
            E::EditVelocity(keys) => {
                v.keyframe_sheet_for(crate::keyframe_sheets::Kind::Velocity, keys, cx)
            }
            E::ScaleKeys(keys) => {
                v.keyframe_sheet_for(crate::keyframe_sheets::Kind::Scale, keys, cx)
            }
            other => v.message = format!("Not available yet: {other:?}"),
        });
    }
    fn view_moved(&self, cx: &mut App) {
        if let Some(controller) = self.0.upgrade()
            && let Some(wake) = &controller.read(cx).playback_wake
        {
            let _ = wake.try_send(());
        }
    }
    fn edit_tool_changed(&self, tool: pm_panel_timeline::EditTool, cx: &mut App) {
        if let Some(controller) = self.0.upgrade() {
            controller
                .read(cx)
                .host
                .borrow()
                .select_timeline_tool(tool.name());
        }
    }
    fn tracks_view(&self, view: Arc<pm_panel_timeline::TimelineModel>, cx: &mut App) {
        if let Some(controller) = self.0.upgrade()
            && let Some(runtime) = &controller.read(cx).builtins.runtime
        {
            runtime.update_timeline_view(view);
        }
    }
    fn timeline_outline(
        &self,
        view: Arc<pm_panel_timeline::TimelineModel>,
        refresh: bool,
        cx: &mut App,
    ) {
        if let Some(controller) = self.0.upgrade()
            && let Some(runtime) = &controller.read(cx).builtins.runtime
        {
            runtime.update_timeline_outline(view, refresh);
        }
    }
    fn view_facts(&self, facts: serde_json::Value, cx: &mut App) {
        if let Some(controller) = self.0.upgrade()
            && let Some(host) = &controller.read(cx).extensions.host
        {
            host.shell_state(serde_json::json!({ "timeline": facts }));
        }
    }
    fn report(&self, message: String, cx: &mut App) {
        // A passing note: it clears once its moment is over (PM-476 kept a
        // timeline view write's failure in the status line for good).
        let _ = self.0.update(cx, |v, cx| {
            if is_locked_status(&message) {
                v.show_locked_status_toast(message, cx);
            } else {
                v.note(message, cx);
            }
        });
    }
    fn command(&self, name: &str, cx: &mut App) {
        crate::timeline_surface::Delegate::run(self, name, vec![], cx);
    }
    fn run(&self, name: &str, args: Vec<Value>, cx: &mut App) {
        if let Some(controller) = self.0.upgrade() {
            controller.read(cx).host.borrow().send_command(name, args);
        }
    }
    fn layer_menu_rows(&self, layer: &str, cx: &App) -> Vec<Value> {
        let Some(controller) = self.0.upgrade() else {
            return vec![];
        };
        let controller = controller.read(cx);
        controller
            .published
            .as_ref()
            .map(|p| crate::layer_commands::layer_menu(p, layer, controller.time(), crate::layer_commands::can_paste()))
            .unwrap_or_default()
    }
    fn menu(
        &self,
        items: Vec<Value>,
        window: &mut Window,
        cx: &mut App,
        choose: Box<dyn FnOnce(Option<usize>, &mut App)>,
    ) {
        crate::v4_native::menu(window, &items, cx, choose);
    }
    fn painters_revision(&self, cx: &App) -> u64 {
        self.0
            .upgrade()
            .and_then(|c| c.read(cx).builtins.runtime.clone())
            .map_or(0, |runtime| runtime.painters_revision())
    }
    fn paint_clips(&self, clips: Value, done: crate::timeline_surface::PaintDone, cx: &mut App) {
        let Some(runtime) = self
            .0
            .upgrade()
            .and_then(|c| c.read(cx).builtins.runtime.clone())
        else {
            return;
        };
        cx.spawn(async move |cx| {
            // One 100 ms deadline for the whole request: a realm that hasn't
            // answered by then is left out of this paint. Answers are bounded
            // here, on the worker, before they reach the main thread.
            let shapes = cx
                .background_executor()
                .spawn(async move {
                    let visible: std::collections::HashSet<String> = clips
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|c| c["id"].as_str().map(str::to_owned))
                        .collect();
                    let tickets = runtime.paint_clips(&clips);
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_millis(100);
                    let mut shapes = pm_panel_timeline::render::Decorations::new();
                    let mut complete = true;
                    for (_, ticket) in tickets {
                        let Ok(ticket) = ticket else { continue };
                        // A painter that threw has answered; one still running
                        // past the deadline makes this paint incomplete.
                        let answer = crate::ticket::answer(ticket, deadline);
                        let Some(Ok(evaluation)) = answer else {
                            complete &= answer.is_some();
                            continue;
                        };
                        if let Some(answer) = painter_answer(&evaluation.value) {
                            pm_panel_timeline::render::add_decorations(
                                &mut shapes,
                                &answer,
                                &visible,
                            );
                        }
                    }
                    (shapes, complete)
                })
                .await;
            cx.update(|cx| done(shapes.0, shapes.1, cx));
        })
        .detach();
    }
    fn extension_menu(
        &self,
        locations: Vec<(&'static str, Value)>,
        items: Vec<Value>,
        window: &mut Window,
        cx: &mut App,
        choose: Box<dyn FnOnce(Option<usize>, &mut App)>,
    ) {
        let Some(controller) = self.0.upgrade() else {
            return;
        };
        if !controller.read(cx).extensions_listen() {
            crate::v4_native::menu(window, &items, cx, choose);
            return;
        }
        let at = window.mouse_position();
        controller.update(cx, |v, cx| {
            v.extension_rows_menu(
                locations,
                &items,
                (f32::from(at.x), f32::from(at.y)),
                choose,
                cx,
            )
        });
    }
}
impl crate::gizmo::Host for ControllerDelegate {
    fn reveal_in_timeline(&self, layer: &str, cx: &mut App) {
        let timeline = self.0.upgrade().and_then(|c| c.read(cx).builtins.timeline.clone());
        if let Some(timeline) = timeline {
            let layer = layer.to_owned();
            timeline.update(cx, |t, cx| t.scroll_to_layer(layer, cx));
        }
    }
    fn sample_color(&self, cx: &App) -> Option<crate::colour_picker::SampleSource> {
        self.0.upgrade()?.read(cx).builtins.natives.sample_color.borrow().clone()
    }
    fn focus_canvas(&self, window: &mut Window, cx: &mut App) {
        let shell = self.0.upgrade().and_then(|c| c.read(cx).shell.clone());
        if let Some(shell) = shell {
            window.defer(cx, move |window, cx| {
                let _ = shell.update(cx, |shell, cx| shell.focus_canvas(window, cx));
            });
        }
    }
    fn effect_visible(&self, layer: &str, effect: &str, cx: &App) -> Option<bool> {
        self.0.upgrade().and_then(|c| c.read(cx).builtins.runtime.as_ref()?.viewer_effect_visible(layer, effect))
    }

    fn drop_project_items(&self, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| {
            let at = v.time();
            v.place_project_items(at, Some(0), cx);
        });
    }
    fn drop_project_svg(&self, alt: bool, point: Option<[f64; 2]>, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| {
            let at = v.time();
            let svg =
                crate::media_import::svg_drop_placement(alt, point.map(|[x, y]| (x, y)), None);
            v.place_project_items_at(at, Some(0), svg, cx);
        });
    }
    fn drop_effect(&self, drop: crate::timeline_surface::EffectDrop, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| v.drop_effect(drop, cx));
    }
    fn drop_files(&self, paths: Vec<std::path::PathBuf>, alt: bool, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| v.drop_on_viewer(paths, alt, cx));
    }
    fn drop_files_at(
        &self,
        paths: Vec<std::path::PathBuf>,
        alt: bool,
        point: Option<[f64; 2]>,
        cx: &mut App,
    ) {
        let _ = self.0.update(cx, |v, cx| {
            v.drop_on_viewer_at(paths, alt, point.map(|[x, y]| (x, y)), cx)
        });
    }
    fn time(&self, cx: &App) -> f64 {
        self.0.upgrade().map_or(0., |c| {
            let controller = c.read(cx);
            let seconds = controller.sought();
            // Pause can land between frames. Evaluate handles on the same
            // frame boundary the viewer uses for its camera and artwork.
            crate::session::frame_start_at(controller.rate, seconds).map_or(seconds, |ticks| {
                ticks as f64 / pm_protocol::common::TICKS_PER_SECOND as f64
            })
        })
    }
    fn playing(&self, cx: &App) -> bool {
        self.0.upgrade().is_some_and(|c| c.read(cx).playing())
    }
    fn frame(&self, _: Bounds<Pixels>, cx: &App) -> Option<crate::gizmo::ViewFrame> {
        self.0.upgrade()?.read(cx).composition_frame()
    }
    fn viewer_bounds(&self, cx: &App) -> Option<Bounds<Pixels>> {
        let r = self.0.upgrade()?.read(cx).host.borrow().viewer_rect.get()?;
        Some(Bounds::new(point(px(r.x), px(r.y)), size(px(r.w), px(r.h))))
    }
    fn tool(&self, cx: &App) -> crate::gizmo::Tool {
        use crate::gizmo::Tool;
        let Some(controller) = self.0.upgrade() else {
            return Tool::Other;
        };
        match controller.read(cx).tool.as_str() {
            "toolSelect" => Tool::Select,
            "toolHand" => Tool::Hand,
            "toolZoom" => Tool::Zoom,
            "toolRotate" => Tool::Rotate,
            "toolAnchor" => Tool::Anchor,
            "toolShape" => Tool::Shape,
            "toolText" => Tool::Text,
            "toolComment" => Tool::Comment,
            "toolPen" => Tool::Pen,
            "toolEditPoints" => Tool::EditPoints,
            "toolBend" => Tool::Bend,
            "toolCut" => Tool::Cut,
            _ => Tool::Other,
        }
    }
    fn custom_tool_event(&self, event: serde_json::Value, cx: &mut App) -> bool {
        let Some(controller) = self.0.upgrade() else {
            return false;
        };
        let c = controller.read(cx);
        let Some(target) = c.tool.strip_prefix(crate::extensions::V4_TOOL) else {
            return false;
        };
        let Some((panel, tool_id)) = target.split_once(':') else {
            return false;
        };
        let Some(runtime) = c.builtins.runtime.clone() else {
            return false;
        };
        let _ = runtime.tool_event(panel, tool_id, &event);
        true
    }
    fn overlay(
        &self,
        lines: Vec<pm_engine_service::OverlayLine>,
        at: Option<crate::gizmo_layer::Placement>,
        cx: &mut App,
    ) {
        let _ = self.0.update(cx, |v, _| v.set_gizmos(lines, at));
    }
    fn marks(&self, marks: Vec<crate::gizmo_layer::Mark>, cx: &mut App) {
        let _ = self.0.update(cx, |v, _| v.gizmo_marks = marks);
    }
    fn depicts(&self, depicts: crate::gizmo_layer::Depicts, time: Option<f64>, cx: &mut App) {
        let _ = self.0.update(cx, |v, _| (v.gizmo_depicts, v.gizmo_time) = (depicts, time));
    }
    fn outline_lock(&self, cx: &App) -> Option<crate::gizmo_layer::Lock> {
        Some(self.0.upgrade()?.read(cx).gizmo_lock.clone())
    }
    fn refuses_3d(&self, cx: &App) -> bool {
        let viewer = self.0.upgrade();
        viewer.is_some_and(|c| c.read(cx).viewer.as_ref().is_some_and(|v| v.status().refused_3d().is_some()))
    }
    fn pick_surface(
        &self,
        at: [f32; 2],
        kind: pm_engine_service::SurfaceQueryKind,
        cx: &App,
    ) -> Option<async_channel::Receiver<Result<pm_engine_service::SurfaceReply, String>>> {
        let c = self.0.upgrade()?;
        let viewer = c.read(cx).viewer.as_ref()?;
        let frame = viewer.status().frame?;
        viewer
            .pick_surface(frame.stamp, frame.time, at, kind)
            .ok()
    }
    fn open_composition(&self, comp: String, cx: &mut App) {
        let _ = self
            .0
            .update(cx, |v, cx| v.open_builtin_composition(&comp, cx));
    }
    fn focus_group(&self, group: Option<String>, cx: &mut App) {
        let _ = self
            .0
            .update(cx, |v, cx| v.focus_builtin_group(group, false, cx));
    }
    fn scene3d_assets(&self, cx: &App) -> Option<Arc<dyn pm_scene3d::geometry::AssetGeometry>> {
        let c = self.0.upgrade()?;
        let originals = c.read(cx).media.originals.clone();
        Some(Arc::new(pm_scene3d::geometry::FileAssets::new(
            originals.into_iter().collect(),
        )))
    }
    fn focus_part(&self, layer: &str, slot: Option<u64>, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| v.focus_part(layer, slot, cx));
    }
    fn studio_shape(&self, free: bool, cx: &mut App) {
        if let Some(c) = self.0.upgrade()
            && let view = &c.read(cx).view
            && let free = (free || view.cover)
            && view.fill.get() != free
        {
            c.update(cx, |v, cx| {
                v.view.fill.set(free);
                let scale = v.view.shown_scale(v.dimensions, v.zoom_limit());
                let mut host = v.host.borrow_mut();
                host.hold_viewer_picture();
                host.viewer_transform(v.dimensions, Some(scale), v.view.shown_pan());
                host.place_viewer();
                // What is drawn over the picture follows with the next layout.
                cx.notify();
            });
        }
    }
    fn studio_view(&self, view: Option<pm_engine_service::studio::FreeView>, cx: &mut App) {
        if let Some(c) = self.0.upgrade()
            && let Some(viewer) = &c.read(cx).viewer
        {
            let _ = viewer.studio_view_at(view, Controller::event_time());
        }
    }
    fn input(&self, at: f64, cx: &mut App) {
        if let Some(c) = self.0.upgrade()
            && let Some(viewer) = &c.read(cx).viewer
        {
            viewer.input_event(at);
        }
    }
    fn layer_menu(&self, layer: Option<String>, window: &mut Window, cx: &mut App) {
        let host = self.0.clone();
        let Some(controller) = self.0.upgrade() else {
            return;
        };
        let time = controller.read(cx).time();
        let at = window.mouse_position();
        let at = (f32::from(at.x), f32::from(at.y));
        // Over nothing: the canvas's own menu (New, as the shipped app; Text
        // is a tool here, not a command) and what extensions add to it.
        let Some(id) = layer else {
            controller.update(cx, |v, cx| {
                let entries = vec![
                    viewer_new_menu(),
                    // `new3d:<kind>` runs Layer ▸ Add 3D Layer with that kind.
                    pm_shell::MenuEntry::submenu(
                        "Add 3D Layer",
                        pm_shell::menu::new3d()
                            .into_iter()
                            .map(|i| match i.args.first().and_then(|a| a.as_str()) {
                                Some(kind) => {
                                    pm_shell::MenuEntry::item(i.label, format!("new3d:{kind}"))
                                }
                                None => pm_shell::MenuEntry::separator(),
                            })
                            .collect(),
                    ),
                ];
                // Then the whole composition, then the view (viewer.ts).
                let tail = canvas_menu_tail(!v.layers().is_empty(), crate::layer_commands::can_paste());
                let locations = vec![("viewer:context", json!({"layerId":null,"time":time}))];
                if let Some(entries) = v.extension_menu_with_tail(locations, entries, tail, at, cx)
                {
                    v.host.borrow().context_menu(&entries, at.0, at.1);
                }
            });
            return;
        };
        // The press selects the layer before the menu opens, but that
        // write may not have published yet: the rows are for this layer.
        let rows = controller
            .read(cx)
            .published
            .as_ref()
            .map(|p| crate::layer_commands::layer_menu(p, &id, time, crate::layer_commands::can_paste()))
            .unwrap_or_default();
        let chosen = rows.clone();
        let choose: crate::timeline_surface::Choose = Box::new(move |index, cx| {
            if let (Some((command, args)), Some(controller)) = (
                index.and_then(|i| crate::layer_commands::layer_menu_choice(&chosen, i)),
                host.upgrade(),
            ) {
                controller
                    .read(cx)
                    .host
                    .borrow()
                    .send_command(&command, args);
            }
        });
        if !controller.read(cx).extensions_listen() {
            crate::v4_native::menu(window, &rows, cx, choose);
            return;
        }
        // The layer's menu with what extensions add for it, as the shipped
        // viewer's layer menu (`layer:context`, then `viewer:context`).
        let layers: Vec<String> = controller
            .read(cx)
            .published
            .as_ref()
            .map(|p| p.selection.layers().to_vec())
            .filter(|layers| layers.contains(&id))
            .unwrap_or_else(|| vec![id.clone()]);
        let locations = vec![
            ("layer:context", json!({"layerId": id, "layerIds": layers})),
            (
                "viewer:context",
                json!({"kind":"layer","layerId":id,"time":time}),
            ),
        ];
        controller.update(cx, |v, cx| {
            v.extension_rows_menu(locations, &rows, at, choose, cx)
        });
    }
    fn navigate(&self, change: crate::gizmo::Navigate, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| v.navigate(change, cx));
    }
    fn report(&self, message: String, cx: &mut App) {
        crate::timeline_surface::Delegate::report(self, message, cx);
    }
    fn shape_variant(&self, cx: &App) -> String {
        self.0
            .upgrade()
            .map_or_else(|| "rect".into(), |c| c.read(cx).shape_variant.clone())
    }
    fn comment_area(&self, area: Option<[f64; 4]>, cx: &mut App) {
        let comments = self.0.upgrade().and_then(|c| c.read(cx).builtins.comments.clone());
        if let Some(comments) = comments {
            cx.defer(move |cx| comments.update(cx, |c, cx| c.mark(area, cx)));
        }
    }
    fn comment(&self, area: [f64; 4], cx: &mut App) {
        let comments = self.0.upgrade().and_then(|c| c.read(cx).builtins.comments.clone());
        if let Some(comments) = comments {
            cx.defer(move |cx| comments.update(cx, |c, cx| c.begin(area, cx)));
        }
    }
    fn still(&self, time: f64, cx: &App) -> Option<crate::gizmo::Still> {
        let c = self.0.upgrade()?;
        let c = c.read(cx);
        let status = c.viewer.as_ref()?.status();
        let (frame, picture) = (status.frame?, status.settled_picture?);
        let shown = picture.time.get() as f64 / pm_protocol::common::TICKS_PER_SECOND as f64;
        (picture.stamp.doc_id == c.published.as_ref()?.snapshot.doc_id
            && picture.stamp.revision == frame.stamp.revision
            && picture.time == frame.time
            && (shown - time).abs() < 0.02)
            .then(|| -> crate::gizmo::Still {
                Arc::new(move || {
                    let (w, h, rgba) = picture.srgb8(crate::comment_attach::STILL_WIDTH)?;
                    image::RgbaImage::from_raw(w, h, rgba)
                })
            })
    }
    fn window_still(&self, cx: &App) -> Option<crate::gizmo::Still> {
        crate::comment_layer::still(&self.0.upgrade()?, cx)
    }
    fn place_at(
        &self,
        area: [f64; 4],
        native: Option<(String, [f64; 4])>,
        cx: &App,
    ) -> Option<(pm_kernel::CommentPlace, [f64; 4])> {
        crate::comment_layer::place_at(&self.0.upgrade()?, area, native, cx)
    }
    fn placed(&self, place: &pm_kernel::CommentPlace, cx: &App) -> Option<[f64; 4]> {
        crate::comment_layer::placed(&self.0.upgrade()?, place, cx)
    }
    fn comment_folder(&self, id: &str, cx: &App) -> Option<std::path::PathBuf> {
        let c = self.0.upgrade()?;
        let c = c.read(cx);
        let name = |id: &str| -> String {
            id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect()
        };
        let project = name(&c.session.as_ref()?.project);
        Some(c.profile.join("comment-files").join(project).join(name(id)))
    }
    fn choose_files(&self, cx: &mut App) -> Option<async_channel::Receiver<Vec<std::path::PathBuf>>> {
        let window = self.0.upgrade()?.read(cx).host.borrow().window.clone();
        Some(crate::platform::attach_paths(&window))
    }
    fn confirm(
        &self,
        question: &str,
        confirm: &'static str,
        cx: &mut App,
    ) -> Option<async_channel::Receiver<Option<bool>>> {
        use crate::alert::{Alert, Button};
        let window = self.0.upgrade()?.read(cx).host.borrow().window.clone();
        let buttons = vec![Button::new(confirm, true).destructive(), Button::new("Cancel", false).cancel()];
        Some(Alert::new(question, "", buttons).sheet(&window))
    }
    fn comment_posted(&self, cx: &mut App) {
        let _ = self.0.update(cx, |v, cx| {
            v.message = "Comment added".into();
            cx.notify();
        });
    }
    fn ask_agent(&self, prompt: String, cx: &mut App) {
        crate::timeline_surface::Delegate::run(self, "agent.ask", vec![json!(prompt)], cx);
    }
    fn comment_pins(&self, pins: Vec<pm_shell::layout::Rect>, cx: &App) {
        if let Some(controller) = self.0.upgrade() {
            controller.read(cx).host.borrow().set_comment_pins(pins);
        }
    }
    fn free_view(&self, cx: &App) -> bool {
        self.0
            .upgrade()
            .and_then(|c| c.read(cx).builtins.gizmos.clone())
            .is_some_and(|g| g.read(cx).studio_free())
    }
    fn pause(&self, cx: &mut App) {
        if let Some(controller) = self.0.upgrade()
            && let Some(viewer) = &controller.read(cx).viewer
        {
            let _ = viewer.command(pm_protocol::clock::TransportCommand::Pause);
        }
    }
    fn command(&self, name: &str, cx: &mut App) {
        crate::timeline_surface::Delegate::command(self, name, cx);
    }
    fn text_selection_changed(&self, cx: &mut App) {
        let controller = self.0.clone();
        cx.defer(move |cx| {
            let _ = controller.update(cx, |v, cx| v.update_view_builtins(cx));
        });
    }
    fn vector_changed(&self, cx: &mut App) {
        let controller = self.0.clone();
        cx.defer(move |cx| {
            let _ = controller.update(cx, |v, cx| {
                if let Some(viewer) = &v.viewer {
                    let layer = v
                        .builtins
                        .gizmos
                        .as_ref()
                        .and_then(|gizmo| gizmo.read(cx).point_edit_layer());
                    let _ = viewer.point_edit_layer(layer);
                }
                v.update_view_builtins(cx);
            });
        });
    }
    fn vector_seek(&self, seconds: f64, cx: &mut App) {
        let _ = self.0.update(cx, |v, _| v.seek(seconds));
    }
    fn text_input(
        &self,
        initial: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Rc<dyn crate::gizmo::text::TextInput>> {
        crate::gizmo::text::native_input(initial, window, cx)
    }
}
struct SurfaceWindow {
    owner: Entity<Controller>,
    panel: String,
    keys: PopoverKeys,
    /// The Agent popover's header drag in progress.
    drag: Option<crate::popover_drag::HeaderDrag>,
    cancelled_press: bool,
    /// The editor window it belongs to (its drop targets, its bounds).
    editor: Option<AnyWindowHandle>,
    /// Settings' AppKit chrome (the owner holds it too, to update it).
    chrome: Option<std::rc::Rc<pm_shell::settings_window::SettingsChrome>>,
}
impl SurfaceWindow {
    /// A press on the popover's header: a drag begins once the pointer
    /// leaves the threshold (before that it is the header's own press).
    fn begin_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::popover_drag::{Area, HeaderDrag, native};
        let (Some(me), Some(editor)) = (pm_shell::os_window(window), self.editor) else {
            return;
        };
        let toolbar = f64::from(self.owner.read(cx).host.borrow().tokens.metrics.toolbar);
        let Ok(Some(content)) =
            cx.update_window(editor, |_, w, _| -> Option<crate::popover_drag::Area> {
                pm_shell::os_window(w).map(|n| native::content(&n))
            })
        else {
            return;
        };
        let area = Area {
            h: content.h - toolbar,
            ..content
        };
        self.drag = Some(HeaderDrag::new(native::pointer(), native::frame(&me), area));
        cx.notify();
    }
    /// The pointer moved with the button down: the popover follows it one
    /// to one, and the editor shows where a release would dock it.
    fn drag_to(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        use crate::popover_drag::native;
        if self.drag.is_none() {
            return false;
        }
        // A release AppKit delivered elsewhere still ends the drag here.
        if !pm_shell::left_button_held() {
            self.end_drag(window, cx);
            return true;
        }
        let Some(origin) = self
            .drag
            .as_mut()
            .and_then(|drag| drag.follow(native::pointer()))
        else {
            return false;
        };
        let Some(me) = pm_shell::os_window(window) else {
            return true;
        };
        native::move_to(&me, origin);
        let docking = self.preview_dock(cx);
        if let Some(drag) = self.drag.as_mut()
            && drag.docking != docking
        {
            drag.docking = docking;
            native::see_through(&me, docking);
        }
        true
    }
    /// The editor's drop preview for the pointer; true over a dock target.
    fn preview_dock(&self, cx: &mut Context<Self>) -> bool {
        use crate::popover_drag::{in_editor, native};
        let Some(editor) = self.editor else {
            return false;
        };
        let panel = self.panel.clone();
        cx.update_window(editor, |root, w, cx| -> Option<bool> {
            let native_window = pm_shell::os_window(w)?;
            let content = native::content(&native_window);
            let at = in_editor(native::pointer(), content);
            let shell = root.downcast::<pm_shell::view::Editor>().ok()?;
            Some(shell.update(cx, |e, cx| e.drag_from_outside(&panel, at, cx)))
        })
        .ok()
        .flatten()
        .unwrap_or(false)
    }
    /// The release: over a dock target the panel docks there (as Pin
    /// does, at that place); elsewhere the popover stays where it was put
    /// and reopens there. A press that never moved is the header's own.
    fn end_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::popover_drag::{native, remembered};
        let Some(drag) = self.drag.take() else {
            return;
        };
        if !drag.moved {
            return;
        }
        let Some(editor) = self.editor else {
            return;
        };
        let panel = self.panel.clone();
        let docked = drag.docking
            && cx
                .update_window(editor, |root, _, cx| -> Option<bool> {
                    let shell = root.downcast::<pm_shell::view::Editor>().ok()?;
                    Some(shell.update(cx, |e, cx| e.drop_from_outside(&panel, cx)))
                })
                .ok()
                .flatten()
                .unwrap_or(false);
        if docked {
            // This window goes; not from inside its own event.
            let owner = self.owner.clone();
            cx.defer(move |cx| {
                let _ = owner.update(cx, |v, cx| v.agent_dropped_in(cx));
            });
            return;
        }
        let _ = cx.update_window(editor, |root, _, cx| {
            if let Ok(shell) = root.downcast::<pm_shell::view::Editor>() {
                shell.update(cx, |e, cx| e.cancel_from_outside(cx));
            }
        });
        if let Some(me) = pm_shell::os_window(window) {
            native::see_through(&me, false);
        }
        let popover = window.bounds().origin;
        if let Ok(corner) = cx.update_window(editor, |_, w, _| w.bounds().origin) {
            let place = remembered(
                (f32::from(popover.x), f32::from(popover.y)),
                (f32::from(corner.x), f32::from(corner.y)),
            );
            self.owner
                .update(cx, |v, _| v.builtins.agent_place = Some(place));
        }
    }
    /// Escape mid-drag: back where it started, nothing docked.
    fn cancel_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::popover_drag::native;
        let Some(drag) = self.drag.take() else {
            return;
        };
        if let Some(me) = pm_shell::os_window(window) {
            native::move_to(&me, drag.start());
            native::see_through(&me, false);
        }
        if let Some(editor) = self.editor {
            let _ = cx.update_window(editor, |root, _, cx| {
                if let Ok(shell) = root.downcast::<pm_shell::view::Editor>() {
                    shell.update(cx, |e, cx| e.cancel_from_outside(cx));
                }
            });
        }
    }
}
/// A popover's own keys. With nothing focused GPUI delivers a key to the
/// window's root only, so the popover's root holds focus whenever nothing
/// inside does; a focused control inside still sees keys first, and what it
/// leaves bubbles to the root (Escape closes the popover).
pub(crate) struct PopoverKeys {
    pub(crate) focus: FocusHandle,
}
impl PopoverKeys {
    pub(crate) fn new(cx: &mut App) -> Self {
        Self {
            focus: cx.focus_handle(),
        }
    }
    /// Nothing in the window is focused: the popover's root takes focus.
    pub(crate) fn claim(&self, window: &mut Window, cx: &mut App) {
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
    }
    /// Plain Escape, the popover's dismissal key.
    pub(crate) fn dismisses(e: &KeyDownEvent) -> bool {
        let m = e.keystroke.modifiers;
        e.keystroke.key == "escape" && !(m.secondary() || m.control || m.alt || m.shift)
    }
}
impl Render for SurfaceWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let size = window.viewport_size();
        let panel = self.panel.clone();
        let popover = self.panel == "agent";
        // Export is a sheet: no title bar band (its window fits its content).
        let sheet = self.panel == "export";
        if panel == "settings" {
            #[cfg(not(target_os = "macos"))]
            return crate::settings_window::render(&self.owner, window, cx).into_any_element();
            #[cfg(target_os = "macos")]
            return div().into_any_element();
        }
        if popover || sheet {
            // A focused control that went away leaves nothing focused.
            self.keys.claim(window, cx);
        }
        let (mut fill, mut band, mut head_h) = (0, 0., 0.);
        let (head, body) = self.owner.update(cx, |v, cx| {
            let (header, colour, titlebar) = {
                let t = v.surface_tokens(&panel);
                // The popover's content, its header too, is on solid
                // `floating` inside the glass frame (agent-panel.md §8).
                let colour = if popover {
                    t.colors.floating
                } else {
                    t.colors.panel
                };
                (t.metrics.header, colour, t.metrics.titlebar)
            };
            fill = colour;
            head_h = header;
            // Windows with a transparent title bar keep their content below it.
            band = if popover || sheet { 0. } else { titlebar };
            // A panel's header row is the dock's; the popover has no dock, so
            // it shows the panel's header (Thread, New Thread, Pin) itself.
            let rect = pm_shell::layout::Rect {
                x: 0.,
                y: 0.,
                w: f32::from(size.width),
                h: f32::from(size.height) + if popover { 0. } else { header } - band,
            };
            let head = popover
                .then(|| v.builtin_header(&panel, rect, false, window, cx))
                .flatten();
            (head, v.builtin_panel(&panel, rect, window, cx))
        });
        // The agent popover's frame is native glass with its content on
        // solid `floating`; other panel windows paint the panel colour.
        div()
            .when(popover, |d| {
                // Escape closes the popover from anywhere in it; a control
                // that uses Escape itself (a menu, the composer's shortcuts)
                // handles it first. Deferred: this window is the one going.
                d.track_focus(&self.keys.focus).on_key_down(cx.listener(
                    |this, e: &KeyDownEvent, window, cx| {
                        // Escape mid-drag puts the popover back; the next closes it.
                        if PopoverKeys::dismisses(e) && this.drag.is_some_and(|d| d.moved) {
                            cx.stop_propagation();
                            this.cancel_drag(window, cx);
                            return;
                        }
                        // Typed before the composer was there to take it:
                        // kept for it (nothing inside has focus yet).
                        let m = e.keystroke.modifiers;
                        if !(m.secondary() || m.control || m.function)
                            && let Some(text) = e.keystroke.key_char.clone()
                            && !text.chars().any(char::is_control)
                            && let Some(view) =
                                this.owner.read(cx).builtins.views.get("agent").cloned()
                            && view.update(cx, |v, _| v.type_early(&text))
                        {
                            cx.stop_propagation();
                            return;
                        }
                        if PopoverKeys::dismisses(e) {
                            cx.stop_propagation();
                            let owner = this.owner.clone();
                            cx.defer(move |cx| {
                                let _ = owner.update(cx, |v, cx| v.close_agent(cx));
                            });
                        }
                    },
                ))
            })
            .when(sheet, |d| {
                // Nothing inside focused: the sheet's keys go to its panel
                // (Return presses Export, Escape cancels), as on any sheet.
                d.track_focus(&self.keys.focus).on_key_down(cx.listener(
                    |this, e: &KeyDownEvent, window, cx| {
                        if !this.keys.focus.is_focused(window) {
                            return;
                        }
                        let panel = this.panel.clone();
                        let view = this.owner.read(cx).builtins.views.get(&panel).cloned();
                        let heard = view
                            .is_some_and(|view| view.update(cx, |v, cx| v.root_key_down(e, window, cx)));
                        // Escape closes every sheet: one whose panel has no
                        // keys of its own (nothing in it yet) is closed here
                        // (PM-472).
                        if !heard && PopoverKeys::dismisses(e) {
                            cx.stop_propagation();
                            let owner = this.owner.clone();
                            cx.defer(move |cx| {
                                let _ = owner.update(cx, |v, cx| v.close_export_sheet(cx));
                            });
                        }
                    },
                ))
            })
            .size_full()
            .overflow_hidden()
            .pt(px(band))
            .bg(rgb(fill))
            // The popover's header is its handle (popover_drag).
            .children(head.map(|head| {
                // Its own row, as tall as a header: the cached header has no
                // height of its own, so the conversation started under it
                // and covered Thread, New Thread and Pin (PM-507).
                div()
                    .id("agent-popover-handle")
                    .w_full()
                    .h(px(head_h))
                    .flex_shrink_0()
                    .bg(rgb(fill))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, window, cx| {
                            this.begin_drag(window, cx)
                        }),
                    )
                    .child(head)
            }))
            .children(body)
            // While a drag is held: every move and the release are the
            // popover's, never the header's controls' or anything else's.
            .when(self.drag.is_some() || self.cancelled_press, |d| {
                let this = cx.entity().downgrade();
                d.child(
                    canvas(
                        |_, _, _| (),
                        move |_, _, window, _| {
                            let pressed = this.clone();
                            window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
                                if phase != DispatchPhase::Capture {
                                    return;
                                }
                                let _ = pressed.update(cx, |v, cx| {
                                    if e.button == MouseButton::Left {
                                        v.cancelled_press = false;
                                    } else if e.button == MouseButton::Right
                                        && (v.cancelled_press || v.drag.is_some_and(|drag| drag.moved))
                                    {
                                        v.cancel_drag(window, cx);
                                        v.cancelled_press = true;
                                        cx.stop_propagation();
                                        cx.notify();
                                    }
                                });
                            });
                            let moved = this.clone();
                            window.on_mouse_event(move |e: &MouseMoveEvent, phase, window, cx| {
                                if phase != DispatchPhase::Capture {
                                    return;
                                }
                                if moved
                                    .update(cx, |v, cx| {
                                        (v.cancelled_press && e.pressed_button.is_some())
                                            || v.drag_to(window, cx)
                                    })
                                    .unwrap_or(false)
                                {
                                    cx.stop_propagation();
                                }
                            });
                            let released = this.clone();
                            window.on_mouse_event(move |e: &MouseUpEvent, phase, window, cx| {
                                if phase != DispatchPhase::Capture {
                                    return;
                                }
                                let _ = released.update(cx, |v, cx| {
                                    if e.button == MouseButton::Right && v.cancelled_press {
                                        cx.stop_propagation();
                                        return;
                                    }
                                    if e.button != MouseButton::Left {
                                        return;
                                    }
                                    if std::mem::take(&mut v.cancelled_press) {
                                        cx.stop_propagation();
                                        return;
                                    }
                                    if v.drag.is_some_and(|d| d.moved) {
                                        cx.stop_propagation();
                                    }
                                    v.end_drag(window, cx);
                                });
                            });
                        },
                    )
                    .absolute()
                    .size_full(),
                )
            })
            .into_any_element()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum AgentToggle {
    Open,
    Close,
    /// The press that toggles already closed it from outside.
    Keep,
}
/// The toolbar's Agent item: an open popover closes; a closed one opens,
/// unless the same press just closed it (the item lies outside the popover).
fn agent_toggle(open: bool, since_dismissed: Option<std::time::Duration>) -> AgentToggle {
    if open {
        AgentToggle::Close
    } else if since_dismissed.is_some_and(|d| d < AGENT_PRESS) {
        AgentToggle::Keep
    } else {
        AgentToggle::Open
    }
}
/// The narrowest docked Agent whose composer row shows every control at
/// its full name (the panel's `NARROWEST`): below it the panel is told it
/// is at its minimum width.
pub(crate) const AGENT_FULL_ROW: f32 = 340.;
/// The docked Agent left the workspace without being parked (closed, not
/// hidden by its toolbar item): it comes back as the popover.
pub(crate) fn returns_to_popover(was_docked: bool, docked: bool, parked: bool) -> bool {
    was_docked && !docked && !parked
}
/// The popover gave up key: it closes when its own editor took it (a press
/// outside the popover), never for another window or app.
/// Where the full-access question stands: the Agent popover when the panel is
/// shown there, else the window that asked, else the editor.
fn consent_window<W>(popover: Option<W>, asking: Option<W>, editor: W) -> W {
    popover.or(asking).unwrap_or(editor)
}
fn agent_dismisses(open: bool, editor_took_key: bool) -> bool {
    open && editor_took_key
}
#[cfg(test)]
mod consent_window_tests {
    /// PM-507 / run 29: the full-access question stood on the editor (the
    /// request comes through its window) and answering it closed the
    /// popover. With the popover open it stands on the popover.
    #[test]
    fn the_full_access_question_stands_on_the_popover_when_it_is_open() {
        assert_eq!(super::consent_window(Some("popover"), Some("editor"), "host"), "popover");
        assert_eq!(super::consent_window(None, Some("editor"), "host"), "editor", "docked");
        assert_eq!(super::consent_window::<&str>(None, None, "host"), "host");
    }
}
#[cfg(test)]
mod popover_keys_tests {
    use super::PopoverKeys;
    use gpui::{
        Context, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
        Styled, TestAppContext, Window, div,
    };
    /// A popover's root as SurfaceWindow draws it: its keys, a control inside.
    struct Popover {
        keys: PopoverKeys,
        inner: FocusHandle,
        dismissed: usize,
    }
    impl Render for Popover {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.keys.claim(window, cx);
            div()
                .track_focus(&self.keys.focus)
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                    if PopoverKeys::dismisses(e) {
                        this.dismissed += 1;
                        cx.stop_propagation();
                    }
                }))
                .size_full()
                .child(div().track_focus(&self.inner).size_full())
        }
    }
    #[gpui::test]
    fn escape_dismisses_a_reopened_popover_with_nothing_inside_focused(cx: &mut TestAppContext) {
        // The reported path: reopened, nothing clicked, Escape.
        let (view, vcx) = cx.add_window_view(|_, cx| Popover {
            keys: PopoverKeys::new(cx),
            inner: cx.focus_handle(),
            dismissed: 0,
        });
        let mut vcx = vcx.clone();
        vcx.run_until_parked();
        vcx.simulate_keystrokes("escape");
        assert_eq!(view.read_with(&vcx, |p, _| p.dismissed), 1);
        // A focused control inside: Escape it leaves still bubbles up.
        view.update_in(&mut vcx, |p, window, cx| window.focus(&p.inner, cx));
        vcx.simulate_keystrokes("escape");
        assert_eq!(view.read_with(&vcx, |p, _| p.dismissed), 2);
        // Modified Escape is not the dismissal key.
        vcx.simulate_keystrokes("shift-escape");
        assert_eq!(view.read_with(&vcx, |p, _| p.dismissed), 2);
    }
}
#[cfg(test)]
mod agent_close_tests {
    use super::*;
    use std::time::Duration;
    #[::core::prelude::v1::test]
    fn closing_the_docked_agent_returns_it_to_its_popover_and_parking_does_not() {
        assert!(
            returns_to_popover(true, false, false),
            "closed: the popover"
        );
        assert!(
            !returns_to_popover(true, false, true),
            "parked: hidden in place"
        );
        assert!(
            !returns_to_popover(false, true, false),
            "docking is no return"
        );
        assert!(!returns_to_popover(false, false, false));
    }
    #[::core::prelude::v1::test]
    fn the_toolbar_item_toggles_the_agent_popover_closed_and_open() {
        // The reported bug: the item only ever opened (activated) it.
        assert_eq!(agent_toggle(true, None), AgentToggle::Close);
        assert_eq!(agent_toggle(false, None), AgentToggle::Open);
        // The press on the item closed it from outside first: stay closed.
        assert_eq!(
            agent_toggle(false, Some(Duration::from_millis(80))),
            AgentToggle::Keep
        );
        // Long after an outside press, the item opens it again.
        assert_eq!(
            agent_toggle(false, Some(Duration::from_secs(5))),
            AgentToggle::Open
        );
    }
    #[::core::prelude::v1::test]
    fn a_press_in_the_editor_closes_the_popover_but_another_window_does_not() {
        assert!(agent_dismisses(true, true));
        assert!(!agent_dismisses(true, false));
        assert!(!agent_dismisses(false, true));
    }
}
/// How long after a press outside the Agent popover closed it a toolbar
/// toggle from that same press is still the press (mouse down to mouse up).
const AGENT_PRESS: std::time::Duration = std::time::Duration::from_millis(600);
/// v1's timeline `gutterWidth` default (`api-helpers.ts`).
const V1_DEFAULT_GUTTER: f64 = 224.;
/// A painter's answer: JSON text (the realm returns `JSON.stringify(…)`),
/// refused past 4 MiB before parsing.
fn painter_answer(text: &str) -> Option<Value> {
    const LIMIT: usize = 4 * 1024 * 1024;
    if text.len() > LIMIT {
        return None;
    }
    match serde_json::from_str::<Value>(text).ok()? {
        Value::String(inner) => serde_json::from_str(&inner).ok(),
        other => Some(other),
    }
}

/// Source forks retain native transport and placement when they retain the
/// shipped canvas. Standalone replacement panels must not get an extra clock
/// or playhead drawn over their own contents.
pub(crate) fn timeline_keeps_native_canvas(surface: &pm_surface::Surface) -> bool {
    surface.nodes().values().any(|n| {
        matches!(n.r#type.as_str(), "canvas" | "frame")
            && n.props.get("id").and_then(Value::as_str) == Some("timeline:surface")
            && n.props.get("surface").and_then(Value::as_str) == Some("timeline")
    })
}

/// Read the timeline root's appearance description from its published surface.
pub(crate) fn timeline_style_metadata(surface: &pm_surface::Surface) -> &Value {
    surface.nodes().values().find(|n| n.props.get("id").and_then(Value::as_str) == Some("timeline"))
        .and_then(|n| n.props.get("metadata")).unwrap_or(&Value::Null)
}

/// The timeline chrome (`workspace.chrome.timeline`, which v1–3 extensions
/// set through `workspace.mutate`, with v4 `timeline.chrome` contributions
/// shown over it by `Builtins::timeline_published`) as the timeline's
/// metrics, within v1's ranges: row height, layer column (gutter) width,
/// ruler height and keyframe size.
pub fn timeline_chrome(mut t: pm_design::Tokens, workspace: &pm_model::Value) -> pm_design::Tokens {
    let chrome = workspace
        .get("chrome")
        .and_then(|c| c.get("timeline"))
        .map(|c| {
            serde_json::from_str::<Value>(&pm_model::json::to_canonical_string(c))
                .unwrap_or(Value::Null)
        })
        .unwrap_or(Value::Null);
    // Main rounds the three lengths and keeps fractional key and corner sizes.
    let field = |key: &str, low: f64, high: f64, round: bool| {
        chrome[key]
            .as_f64()
            .filter(|v| v.is_finite())
            .map(|v| if round { v.round() } else { v }.clamp(low, high))
    };
    let own_ruler = t.metrics.ruler;
    let m = &mut t.metrics;
    for (target, value) in [
        (&mut m.track_row, field("rowHeight", 22., 48., true)),
        // v1 wrote its default (224) into every workspace; only another value
        // is a person's choice. `showHeaders: false` or `gutterWidth: 0` hides
        // the track/layer header column completely (0 px).
        (
            &mut m.layer_column,
            if chrome["showHeaders"] == Value::Bool(false)
                || chrome["showTrackHeaders"] == Value::Bool(false)
            {
                Some(0.)
            } else {
                field("gutterWidth", 0., 640., true).filter(|w| *w != V1_DEFAULT_GUTTER)
            },
        ),
        (&mut m.ruler, field("rulerHeight", 20., 42., true)),
        (&mut m.keyframe, field("keyframeSize", 4., 12., false)),
        // Main draws clip bars with at most a 5-point corner.
        (
            &mut m.clip_radius,
            field("clipRadius", 0., 12., false).map(|r| r.min(5.)),
        ),
    ] {
        if let Some(value) = value {
            *target = value as f32;
        }
    }
    if let Some(size) = field("timecodeSize", 9., 48., false) {
        t.typography.timecode = size as f32;
        t.metrics.ruler = t.metrics.ruler.max((t.typography.timecode * t.typography.dense_leading).ceil());
    }
    // A reversed surface order swaps the track and gutter fills (T1).
    let reversed = workspace
        .get("chrome")
        .and_then(|c| c.get("timelineSurfaceOrder"))
        .and_then(|o| {
            pm_model::json::to_canonical_string(o)
                .parse::<String>()
                .ok()
        })
        .is_some_and(|o| o == "\"reversed\"");
    if reversed {
        std::mem::swap(&mut t.colors.panel, &mut t.colors.panel_secondary);
    }
    // Column headers share the ruler's band (the outline's 20-point strip):
    // the ruler grows by that so the rows stay level with their names. In the
    // editor's look v1's written default (24) gives way to the native ruler,
    // and a height saved for a taller one holds the strip already.
    let band = column_header_band(&chrome);
    if t.aqua() && t.metrics.ruler == 24. {
        t.metrics.ruler = own_ruler;
    }
    if t.aqua() && t.metrics.ruler > own_ruler {
        t.metrics.ruler = t.metrics.ruler.max(own_ruler + band);
    } else {
        t.metrics.ruler += band;
    }
    t
}

/// The column headers' band in the timeline's ruler: 20 points while they
/// show over a chosen set of columns, else none.
pub fn column_header_band(chrome: &Value) -> f32 {
    if chrome["showColumnHeaders"] == Value::Bool(true) && chrome["columns"].is_array() {
        COLUMN_HEADER_BAND
    } else {
        0.
    }
}
/// The outline's column-header strip (`ColumnHeaderStrip`, 20 points).
pub const COLUMN_HEADER_BAND: f32 = 20.;

/// Panels with transport, evaluated values, viewer chrome or live runs.
fn follows_view(panel: &str, selected: bool) -> bool {
    match panel {
        "viewer" | "timeline" | "agent" | "export" => true,
        panel => selected && crate::v4_view::follows_selection(panel),
    }
}

/// Whether Properties has anything to follow while playing: a selected layer's
/// values move with time. With nothing selected it shows the composition's
/// fields, which don't, and republishing them every frame repainted the window
/// for nothing; with native controls hosted that held each present behind a
/// control transaction (Fable 5.5 at 36 s: 24 fps with Properties open, 29.5
/// closed).
pub(crate) fn follows_selection(published: Option<&pm_kernel::Published>) -> bool {
    published.is_some_and(|p| !p.selection.layers().is_empty())
}

/// How often a playing Properties follows a selected layer: about ten times
/// a second, as v1's inspector did (15 Hz). Each publication repaints the
/// window, and with native controls hosted that present waits behind a
/// control transaction: following every frame held Fable 5.5 at 36 s to
/// 24 fps (drawable p95 52 ms) with an animated layer selected.
const FOLLOW_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

/// Whether a playing Properties takes `frame` now: at most every
/// `FOLLOW_EVERY`, except a jump (a seek or a loop wrap) of more than half a
/// second, which shows at once. Pause, stop and selection changes publish
/// through `update_builtins`, not here, so they are never held back.
pub(crate) fn follow_due(
    last_frame: Option<i64>,
    last_at: Option<std::time::Instant>,
    frame: i64,
    now: std::time::Instant,
) -> bool {
    let jumped = last_frame
        .is_none_or(|last| (frame - last).abs() > pm_protocol::common::TICKS_PER_SECOND / 2);
    jumped || last_at.is_none_or(|at| now.duration_since(at) >= FOLLOW_EVERY)
}

#[cfg(test)]
mod follow_selection_tests {
    use super::{FOLLOW_EVERY, follow_due, follows_selection};
    use crate::v4_view_tests::{PROJECT, rig_project};
    use pm_kernel::{Caller, Request, SelectionCall};
    use std::time::{Duration, Instant};

    #[test]
    fn view_updates_wake_only_panels_with_live_inputs() {
        for panel in ["easing", "assets", "fxbrowser", "settings"] {
            assert!(!super::follows_view(panel, true), "{panel}");
        }
        for panel in ["inspector", "layer-effects", "color"] {
            assert!(super::follows_view(panel, true), "{panel}");
            assert!(!super::follows_view(panel, false), "{panel}");
        }
        for panel in ["viewer", "timeline", "agent", "export"] {
            assert!(super::follows_view(panel, false), "{panel}");
        }
    }

    /// Plays 60 content frames through the gate `follow_playback` uses and the
    /// production Properties realm, and counts the publications that reach the
    /// app. Each one repaints the window.
    fn publications_while_playing(rig: &crate::v4_view_tests::Rig) -> usize {
        let _ = rig.runtime.take_publications();
        let mut published = 0;
        let tick = pm_protocol::common::TICKS_PER_SECOND / 30;
        let start = Instant::now();
        let (mut last_frame, mut last_at) = (None, None);
        for frame in 0..60i64 {
            let p = rig.kernel.published(PROJECT);
            let now = start + Duration::from_micros(33_333 * frame as u64);
            if !follows_selection(p.as_deref())
                || !follow_due(last_frame, last_at, frame * tick, now)
            {
                continue;
            }
            (last_frame, last_at) = (Some(frame * tick), Some(now));
            let ticket = rig
                .runtime
                .follow_time("inspector", frame as f64 / 30., true)
                .expect("Properties is mounted")
                .expect("follow_time");
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                if let Some(result) = ticket.try_take() {
                    result.expect("Properties publish");
                    break;
                }
                assert!(Instant::now() < deadline, "Properties did not settle");
                std::thread::sleep(Duration::from_millis(1));
            }
            published += rig
                .runtime
                .take_publications()
                .iter()
                .filter(|p| p.panel == "inspector")
                .count();
        }
        published
    }

    /// 98eb42792 republished Properties on every content frame while playing,
    /// even with nothing selected (composition fields, which don't change with
    /// time). That repaint held Fable 5.5 to 24 fps with Properties open.
    #[::core::prelude::v1::test]
    fn properties_follows_playback_only_with_a_selected_layer() {
        // One shape whose opacity animates 0 → 100 over its 10 s.
        let rig = rig_project(
            "inspector",
            r##"{"id":"synthetic","name":"Synthetic Film","compId":"c","w":640,"h":360,"fps":30,"dur":10,"bg":"#000000","assets":{},"comps":{},"layers":[{"id":"a","type":"shape","name":"Headline","from":0,"dur":10,"on":true,"lock":false,"p":{"opacity":{"v":100,"kf":[{"t":0,"v":0},{"t":10,"v":100}]},"position.x":{"v":320,"kf":[]},"position.y":{"v":180,"kf":[]}},"d":{"w":100,"h":100},"fx":[]}]}"##,
        );
        assert!(!follows_selection(None));
        assert_eq!(
            publications_while_playing(&rig),
            0,
            "nothing selected: no publication per frame"
        );
        let select = SelectionCall::Layers {
            ids: vec!["a".into()],
            add: false,
        };
        rig.kernel
            .call(PROJECT, Request::new(Caller::native(), select))
            .wait()
            .unwrap()
            .unwrap();
        let followed = publications_while_playing(&rig);
        assert!(
            (12..=20).contains(&followed),
            "a selected animated layer follows ~10 times a second, not every frame: {followed}"
        );
    }

    /// Playing at 30 fps with a layer selected, Properties follows at most
    /// every 100 ms (every fourth frame at 30 fps: 15 updates in 2 s), not every
    /// frame; a seek shows at once.
    #[::core::prelude::v1::test]
    fn a_playing_selected_layer_follows_about_ten_times_a_second() {
        let tick = pm_protocol::common::TICKS_PER_SECOND / 30;
        let start = std::time::Instant::now();
        let (mut last_frame, mut last_at, mut taken) = (None, None, 0);
        for i in 0..60i64 {
            let now = start + std::time::Duration::from_micros(33_333 * i as u64);
            let frame = i * tick;
            if follow_due(last_frame, last_at, frame, now) {
                taken += 1;
                (last_frame, last_at) = (Some(frame), Some(now));
            }
        }
        assert!(
            (12..=20).contains(&taken),
            "2 s of playback took {taken} updates"
        );
        // A seek of more than half a second shows on the next frame.
        let now = last_at.unwrap() + FOLLOW_EVERY / 4;
        let seek = last_frame.unwrap() + 20 * tick;
        let next = last_frame.unwrap() + tick;
        assert!(follow_due(last_frame, last_at, seek, now));
        assert!(!follow_due(last_frame, last_at, next, now));
    }
}

/// The viewer canvas menu's closing rows (viewer.ts): the composition's
/// Paste and Select All Layers, then its view and settings.
pub(crate) fn canvas_menu_tail(has_layers: bool, can_paste: bool) -> Vec<pm_shell::MenuEntry> {
    let mut select = pm_shell::MenuEntry::item("Select All Layers", "selectAll");
    select.enabled = has_layers;
    let mut paste = pm_shell::MenuEntry::item("Paste", "pasteLayers");
    paste.enabled = can_paste;
    vec![
        paste,
        select,
        pm_shell::MenuEntry::separator(),
        pm_shell::MenuEntry::item("Fit Composition in View", "fitComposition"),
        pm_shell::MenuEntry::item("Composition Settings…", "compositionSettings"),
    ]
}

#[cfg(test)]
mod canvas_menu_tests {
    /// Right-clicking empty canvas ends as viewer.ts does: Paste, Select All
    /// Layers (off in an empty composition), then Fit Composition in View
    /// and Composition Settings…, each a command the app routes.
    #[test]
    fn the_canvas_menu_closes_with_the_composition_rows_in_electrons_order() {
        let rows = super::canvas_menu_tail(true, true);
        let labels: Vec<_> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Paste",
                "Select All Layers",
                "",
                "Fit Composition in View",
                "Composition Settings…"
            ]
        );
        let commands: Vec<_> = rows.iter().map(|r| r.command.as_str()).collect();
        assert_eq!(
            commands,
            [
                "pasteLayers",
                "selectAll",
                "",
                "fitComposition",
                "compositionSettings"
            ]
        );
        assert!(rows.iter().all(|r| r.enabled || r.label.is_empty()));
        let empty = super::canvas_menu_tail(false, false);
        assert!(!empty[1].enabled, "nothing to select");
        assert!(!empty[0].enabled, "clipboard is empty");
        assert!(empty[3].enabled && empty[4].enabled);
    }
}

/// Requests answered while their panel is still mounting: they only read
/// or measure, never edit. The Export sheet asks for its 3D estimate from its
/// first snapshot; the Project panel asks for its list/grid choice before
/// its first render (refused, its grid drew no thumbnails).
fn answers_before_ready(operation: &str) -> bool {
    // Settings telling its window's sidebar what it lists edits nothing.
    // Layer 5/6 extension capabilities (`ext.*`) must work immediately during
    // `activate()` and initial render (e.g. listing home folder or reading
    // persistent storage before first surface commit).
    operation.starts_with("ext.")
        || matches!(
            operation,
            "export.estimate" | "project.view" | "settings.sidebar"
        )
}

/// The Project panel's view for `project` in the per-project choices at
/// `path`: `set` saves one, else the saved one (a list until chosen).
fn project_view(
    path: &std::path::Path,
    project: Option<&str>,
    set: Option<String>,
) -> Result<String, String> {
    let mut choices: serde_json::Map<String, Value> = std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let key = project.unwrap_or("");
    match set {
        Some(view) if view == "list" || view == "grid" => {
            choices.insert(key.to_owned(), Value::from(view.clone()));
            let _ = std::fs::create_dir_all(path.parent().expect("a folder"));
            std::fs::write(path, Value::Object(choices).to_string())
                .map(|()| view)
                .map_err(|e| format!("The view choice wasn't saved: {e}"))
        }
        Some(other) => Err(format!("Unknown Project view {other}")),
        None => Ok(choices
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| *v == "grid")
            .unwrap_or("list")
            .to_owned()),
    }
}

#[cfg(test)]
mod project_view_tests {
    /// The Project panel's first question (its list/grid choice) is answered
    /// while it mounts; edits still wait for the panel.
    #[test]
    fn the_view_choice_is_answered_while_the_panel_mounts() {
        assert!(super::answers_before_ready("project.view"));
        assert!(super::answers_before_ready("export.estimate"));
        assert!(!super::answers_before_ready("project.effect"));
    }
    /// Each project keeps its own list/grid choice; one never chosen opens
    /// as a list.
    #[test]
    fn each_project_keeps_its_own_view() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Project/view.json");
        let view = |project, set: Option<&str>| {
            super::project_view(&path, Some(project), set.map(str::to_owned)).unwrap()
        };
        assert_eq!(view("a", None), "list");
        assert_eq!(view("a", Some("grid")), "grid");
        assert_eq!(view("b", None), "list");
        assert_eq!(view("a", None), "grid");
        assert_eq!(view("b", Some("list")), "list");
        assert_eq!(view("b", None), "list");
        assert_eq!(view("a", None), "grid");
        assert!(super::project_view(&path, Some("a"), Some("tiles".into())).is_err());
    }
}

impl Controller {
    /// The open project's asset names, by id (what the Project shows).
    pub(crate) fn asset_names(&self) -> std::collections::HashMap<String, String> {
        let Some(published) = &self.published else {
            return Default::default();
        };
        let Some(pm_model::doc::NodeKind::Object(assets)) = published
            .snapshot
            .root()
            .and_then(|r| r.get("assets"))
            .map(|a| a.kind())
        else {
            return Default::default();
        };
        assets
            .iter()
            .filter_map(|(id, record)| {
                let name = record.get("name")?.to_value().as_str()?.to_owned();
                Some((id.as_str()?.to_owned(), name))
            })
            .collect()
    }
}

/// What a request can name in the project, by section: the open composition's
/// layers from the top, the compositions, then the media. A name shared
/// within a section is listed once.
fn project_names(
    published: &pm_kernel::Published,
    assets: &std::collections::HashMap<String, String>,
) -> Vec<(&'static str, String)> {
    let mut names: Vec<_> = published
        .snapshot
        .layers(None)
        .into_iter()
        .map(|layer| ("Layers", layer.name))
        .collect();
    if let Some(pm_model::doc::NodeKind::Object(comps)) =
        published.snapshot.root().and_then(|r| r.get("comps")).map(|c| c.kind())
    {
        names.extend(comps.iter().filter_map(|(_, comp)| {
            Some(("Compositions", comp.get("name")?.to_value().as_str()?.to_owned()))
        }));
    }
    let mut media: Vec<_> = assets.values().map(|name| ("Media", name.clone())).collect();
    media.sort_by_cached_key(|(_, name)| name.to_lowercase());
    names.extend(media);
    let mut listed = std::collections::HashSet::new();
    names.retain(|entry| !entry.1.trim().is_empty() && listed.insert(entry.clone()));
    names
}
/// Whether a panel's window is there. Off the Mac the Export sheet's is the
/// editor's own, and that may be the one being updated now, which can't be
/// updated again.
fn window_stands(window: &AnyWindowHandle, cx: &mut App) -> bool {
    window.update(cx, |_, _, _| ()).is_ok()
        || cfg!(not(target_os = "macos")) && cx.windows().contains(window)
}

/// The files Quick Look shows for Space on `pressed`: the whole selection
/// when it holds that item (the arrow keys then move through it), else that
/// item; each asset's original, an image sequence as its first frame.
fn quick_look_files(
    selection: &[String],
    pressed: &str,
    originals: &std::collections::BTreeMap<String, std::path::PathBuf>,
) -> Vec<(String, std::path::PathBuf)> {
    let ids: Vec<&str> = if selection.iter().any(|s| s == pressed) {
        selection.iter().map(String::as_str).collect()
    } else {
        vec![pressed]
    };
    ids.into_iter()
        .filter_map(|id| Some((id, originals.get(id)?)))
        .map(|(id, path)| {
            let file = match pm_media::image::sequence::Manifest::read(path) {
                Ok(Some(sequence)) => (sequence.first..=sequence.last)
                    .map(|n| sequence.file(n))
                    .find(|f| f.is_file())
                    .unwrap_or_else(|| path.clone()),
                _ => path.clone(),
            };
            (id.to_owned(), file)
        })
        .collect()
}

#[cfg(test)]
mod quick_look_tests {
    /// Space on a selected item shows the selection's originals in order;
    /// on an item outside the selection, that item alone; items without an
    /// original (compositions) are left out.
    #[test]
    fn quick_look_shows_the_selections_originals() {
        let originals: std::collections::BTreeMap<String, std::path::PathBuf> = [
            ("a".to_owned(), "/m/a.mov".into()),
            ("b".to_owned(), "/m/b.png".into()),
        ]
        .into();
        let selection = ["b".to_owned(), "c".to_owned(), "a".to_owned()];
        assert_eq!(
            super::quick_look_files(&selection, "a", &originals),
            [
                ("b".to_owned(), std::path::PathBuf::from("/m/b.png")),
                ("a".to_owned(), "/m/a.mov".into())
            ]
        );
        assert_eq!(
            super::quick_look_files(&["b".to_owned()], "a", &originals),
            [("a".to_owned(), std::path::PathBuf::from("/m/a.mov"))]
        );
    }

    #[test]
    fn a_request_can_name_what_the_project_holds_each_name_once() {
        use serde_json::json;
        let kernel = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        let layer = |id: &str, name: &str| json!({"id":id,"name":name,"type":"solid","dur":5});
        let source = json!({"id":"p","compId":"c","w":64,"h":64,"fps":30,"dur":5,
            "layers":[layer("a","Title"),layer("b","Sky"),layer("d","Title")],
            "comps":{"e":{"id":"e","name":"Film","w":64,"h":64,"fps":30,"dur":5,"layers":[]}}});
        kernel
            .handle()
            .open(
                "p",
                pm_kernel::OpenSource::Untitled(pm_model::json::parse(&source.to_string()).unwrap()),
            )
            .wait()
            .unwrap()
            .unwrap();
        let assets = [("1", "sky.png"), ("2", "Bed.wav")]
            .map(|(id, name)| (id.to_owned(), name.to_owned()))
            .into();
        let names = super::project_names(&kernel.handle().published("p").unwrap(), &assets);
        let names: Vec<_> = names.iter().map(|(of, name)| (*of, name.as_str())).collect();
        assert_eq!(
            names,
            [
                ("Layers", "Title"),
                ("Layers", "Sky"),
                ("Compositions", "Film"),
                ("Media", "Bed.wav"),
                ("Media", "sky.png"),
            ]
        );
    }

    #[test]
    fn studio_add_choices_includes_blender_lights_null_meshes_and_camera() {
        let choices = super::studio_add_choices();
        let has = |cmd: &str| choices.iter().any(|c| c.command == cmd);
        for cmd in [
            "new3d:point",
            "new3d:sun",
            "new3d:spot",
            "new3d:area",
            "new3d:null",
            "new3d:box",
            "new3d:sphere",
            "new3d:camera",
        ] {
            assert!(has(cmd), "missing Shift+A choice {cmd}");
        }
    }

    #[test]
    fn studio_add_choices_group_every_command_and_support_flat_search() {
        use pm_shell::transient::{Picker, PickerRow};
        let mut menu = Picker {
            choices: super::studio_add_choices(),
            grouped: true,
            open: true,
            ..Default::default()
        };
        let expected = [
            ("Mesh", 9),
            ("Light", 4),
            ("3D Null", 1),
            ("Camera", 1),
            ("Light Presets", 5),
            ("Environment", 3),
            ("Nature", 6),
        ];
        let rows = menu.rows();
        assert_eq!(rows.len(), expected.len());
        let mut reachable = Vec::new();
        for (place, (row, (label, count))) in rows.into_iter().zip(expected).enumerate() {
            let index = match row {
                PickerRow::Category(index) => {
                    assert_eq!(menu.choices[index].category, label);
                    menu.point(Some(place));
                    let items = menu.submenu_choices();
                    assert_eq!(items.len(), count);
                    reachable.extend(items);
                    index
                }
                PickerRow::Choice(index) => {
                    assert_eq!(menu.choices[index].label, label);
                    assert_eq!(count, 1);
                    reachable.push(index);
                    index
                }
                PickerRow::Provider(_) => panic!("unexpected provider row"),
            };
            assert!(menu.choices[index].menu_icon.is_some());
        }
        reachable.sort_unstable();
        assert_eq!(reachable, (0..menu.choices.len()).collect::<Vec<_>>());
        menu.search("spot".into());
        assert!(menu.submenu.is_none());
        assert_eq!(menu.navigate("enter").as_deref(), Some("new3d:spot"));
    }
}

pub(crate) fn studio_add_choices() -> Vec<pm_shell::transient::Choice> {
    use pm_shell::transient::Choice;
    let item = |label: &str, cmd: &str, cat: &str, detail: &str, aliases: &[&str]| {
        let mut c = Choice::new(label, cmd).within(cat);
        c.menu_icon = match cat {
            "Mesh" => Some("cube"),
            "Light" => Some("lightbulb"),
            "Empty" => Some("plus.viewfinder"),
            "Camera" => Some("video"),
            "Light Presets" => Some("slider.horizontal.3"),
            "Environment" => Some("globe"),
            "Nature" => Some("leaf"),
            _ => None,
        };
        if !detail.is_empty() {
            c = c.detail(detail);
        }
        if !aliases.is_empty() {
            c = c.with_aliases(aliases.iter().map(|s| (*s).to_owned()).collect());
        }
        c
    };
    vec![
        // Mesh
        item("Cube", "new3d:box", "Mesh", "", &["Box", "Mesh"]),
        item("Sphere", "new3d:sphere", "Mesh", "", &["UV Sphere", "Ball", "Mesh"]),
        item("Plane", "new3d:plane", "Mesh", "", &["Floor", "Quad", "Mesh"]),
        item("Cylinder", "new3d:cylinder", "Mesh", "", &["Tube", "Mesh"]),
        item("Cone", "new3d:cone", "Mesh", "", &["Pyramid", "Mesh"]),
        item("Torus", "new3d:torus", "Mesh", "", &["Donut", "Ring", "Mesh"]),
        item("Capsule", "new3d:capsule", "Mesh", "", &["Pill", "Mesh"]),
        item("Icosphere", "new3d:icosahedron", "Mesh", "", &["Ico Sphere", "Mesh"]),
        item(
            "Import 3D Model…",
            "new3d:import",
            "Mesh",
            "Import GLB, GLTF, USDZ, OBJ, or FBX",
            &["GLB", "GLTF", "USDZ", "OBJ", "FBX", "Model"],
        ),
        // Light (Blender's 4 core light types)
        item(
            "Point Light",
            "new3d:point",
            "Light",
            "Omnidirectional light radiating in all directions",
            &["Point", "Bulb", "Omni", "Light"],
        ),
        item(
            "Sun Light",
            "new3d:sun",
            "Light",
            "Directional parallel sunlight across the whole scene",
            &["Sun", "Directional", "Light"],
        ),
        item(
            "Spot Light",
            "new3d:spot",
            "Light",
            "Focused cone with adjustable spread & softness",
            &["Spot", "Spotlight", "Cone", "Light"],
        ),
        item(
            "Area Light",
            "new3d:area",
            "Light",
            "Softbox emitter with adjustable width & height",
            &["Area", "Softbox", "Rect", "Light"],
        ),
        // Empty / Rig
        item(
            "3D Null",
            "new3d:null",
            "Empty",
            "Empty 3D transform locator for rigging & parenting",
            &["Empty", "Null", "Null Object", "Plain Axes", "Rig"],
        ),
        // Camera
        item(
            "Camera",
            "new3d:camera",
            "Camera",
            "Perspective or orthographic 3D camera",
            &["Shot", "Lens"],
        ),
        // Light Presets
        item("Rim Strip Left", "new3d:preset:rim_left", "Light Presets", "", &["Light", "Preset"]),
        item("Rim Strip Right", "new3d:preset:rim_right", "Light Presets", "", &["Light", "Preset"]),
        item("Top Softbox", "new3d:preset:top", "Light Presets", "", &["Light", "Preset"]),
        item(
            "Edge Highlight Card",
            "new3d:preset:edge_card",
            "Light Presets",
            "",
            &["Light", "Preset"],
        ),
        item("Strip Light", "new3d:preset:strip", "Light Presets", "", &["Light", "Preset"]),
        // Environment
        item("Sky", "new3d:sky", "Environment", "Physical atmosphere & world sky", &["World", "HDRI"]),
        item("Fog Volume", "new3d:fog", "Environment", "Volumetric fog box or sphere", &["Volume"]),
        item("Terrain", "new3d:terrain", "Environment", "Procedural landscape heightfield", &["Landscape"]),
        // Nature
        item("Pine Trees", "new3d:scatter:conifer", "Nature", "", &["Scatter", "Trees"]),
        item("Oak Trees", "new3d:scatter:broadleaf", "Nature", "", &["Scatter", "Trees"]),
        item("Birch Trees", "new3d:scatter:birch", "Nature", "", &["Scatter", "Trees"]),
        item("Bushes", "new3d:scatter:bush", "Nature", "", &["Scatter"]),
        item("Grass", "new3d:scatter:grass", "Nature", "", &["Scatter"]),
        item("Rocks", "new3d:scatter:rock", "Nature", "", &["Scatter"]),
    ]
}

pub(crate) fn viewer_new_menu() -> pm_shell::MenuEntry {
    pm_shell::MenuEntry::submenu(
        "New",
        vec![
            pm_shell::MenuEntry::item("Solid", "newSolid"),
            pm_shell::MenuEntry::item("Camera", "newCamera"),
            pm_shell::MenuEntry::item("Shape Layer", "newShape"),
            pm_shell::MenuEntry::item("Adjustment Layer", "newAdjustment"),
            pm_shell::MenuEntry::item("Null Object", "newNull"),
            pm_shell::MenuEntry::separator(),
            pm_shell::MenuEntry::item("Composition…", "newComposition"),
        ],
    )
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MemoryRecovery {
    Restarting,
    Restarted,
    /// Out of memory again.
    Failed,
    /// It didn't come up, the second time either.
    NotStarted,
}
impl MemoryRecovery {
    fn after_failure(previous: Option<Self>, error: &pm_runtime_v8::Error) -> Self {
        if previous.is_none() {
            Self::Restarting
        } else if error.is_memory() {
            Self::Failed
        } else {
            Self::NotStarted
        }
    }
    /// Only its Reload button starts it again.
    fn stopped(self) -> bool {
        matches!(self, Self::Failed | Self::NotStarted)
    }
}
fn builtin_title(id: &str) -> &str {
    pm_builtins::builtin_panel(id).map_or(id, |panel| panel.title.as_str())
}
fn panel_recovery_message(id: &str, state: MemoryRecovery) -> String {
    let title = builtin_title(id);
    match state {
        MemoryRecovery::Failed => format!("{title} ran out of memory"),
        MemoryRecovery::NotStarted => format!("{title} couldn’t start"),
        _ => format!("Reloading {title}…"),
    }
}

#[cfg(test)]
mod memory_recovery_tests {
    use super::{MemoryRecovery, panel_recovery_message};

    #[test]
    fn restarts_once_then_shows_the_reload_error() {
        let full = pm_runtime_v8::Error::Quota("heap");
        let first = MemoryRecovery::after_failure(None, &full);
        assert_eq!(first, MemoryRecovery::Restarting);
        assert_eq!(
            MemoryRecovery::after_failure(Some(first), &full),
            MemoryRecovery::Failed
        );
        assert_eq!(
            MemoryRecovery::after_failure(Some(MemoryRecovery::Restarted), &full),
            MemoryRecovery::Failed
        );
        assert_eq!(
            panel_recovery_message("timeline", MemoryRecovery::Failed),
            "Timeline ran out of memory"
        );
        assert_eq!(
            panel_recovery_message("inspector", MemoryRecovery::Failed),
            "Properties ran out of memory"
        );
    }

    /// A start that is cut off is tried again, whatever cut it off, and the
    /// second failure leaves a button: never an empty panel.
    #[test]
    fn a_start_that_fails_is_tried_again_then_shows_reload() {
        let cut = pm_runtime_v8::Error::Terminated;
        let first = MemoryRecovery::after_failure(None, &cut);
        assert_eq!(first, MemoryRecovery::Restarting);
        let second = MemoryRecovery::after_failure(Some(first), &cut);
        assert!(second.stopped());
        assert_eq!(panel_recovery_message("assets", second), "Project couldn’t start");
    }

    #[test]
    fn only_memory_errors_recover() {
        use pm_runtime_v8::{Error, HEAP_FULL};
        assert!(Error::Quota("heap").is_memory());
        assert!(Error::Quota(HEAP_FULL).is_memory());
        assert!(Error::Quota("external memory").is_memory());
        assert!(!Error::Quota("source bytes").is_memory());
        assert!(!Error::Closed.is_memory());
    }
}
/// A side panel's body: the scroller, a scroll layer, around the panel. A
/// view of its own, cached, so a wheel step that only moves the offset
/// replays its drawing instead of the window laying the panel out again.
pub(crate) struct PanelBody {
    id: SharedString,
    view: Entity<crate::v4_view::SurfaceView>,
    handle: ScrollHandle,
    thumb: Entity<PanelThumb>,
    /// The panel's height: its content, at least the slot.
    height: f32,
    min_height: f32,
    leading_slots: Vec<Entity<crate::v4_view::SurfaceView>>,
    trailing_slots: Vec<Entity<crate::v4_view::SurfaceView>>,
}
impl PanelBody {
    /// Panel `id`'s body around `view` alone, as tall as the panel's content
    /// and at least its slot of `body` points.
    pub(crate) fn around(
        id: &str,
        view: &Entity<crate::v4_view::SurfaceView>,
        handle: &ScrollHandle,
        thumb: &Entity<PanelThumb>,
        body: f32,
        cx: &App,
    ) -> Self {
        Self {
            id: SharedString::from(format!("panel-body-{id}")),
            view: view.clone(),
            handle: handle.clone(),
            thumb: thumb.clone(),
            height: view.read(cx).body_height(body),
            min_height: body,
            leading_slots: vec![],
            trailing_slots: vec![],
        }
    }
    /// Panel `id`'s body view in `bodies` with this content, made on first
    /// use (the UI-latency bench draws its panels through this too).
    pub(crate) fn sync(
        self,
        bodies: &mut BTreeMap<String, Entity<PanelBody>>,
        id: &str,
        cx: &mut App,
    ) -> Entity<PanelBody> {
        let Some(shown) = bodies.get(id).cloned() else {
            let body = cx.new(|_| self);
            bodies.insert(id.into(), body.clone());
            return body;
        };
        shown.update(cx, |b, cx| {
            // Half a point: the content's height is measured again every frame.
            if (b.height - self.height).abs() > 0.5
                || (b.min_height - self.min_height).abs() > 0.5
                || b.view != self.view
                || b.leading_slots != self.leading_slots
                || b.trailing_slots != self.trailing_slots
            {
                *b = self;
                cx.notify();
            }
        });
        shown
    }
    /// The body in its slot. The dock's column moves it: it replays its last
    /// drawing at the new place, as far as its rows were built.
    /// While a list inside is being scrolled, that list records its rows
    /// instead: inside this recording its steps could not be replayed, and
    /// the start of every scroll drew Properties twice.
    pub(crate) fn shown(body: &Entity<PanelBody>) -> impl IntoElement {
        let built = body.downgrade();
        body.clone()
            .cached(StyleRefinement::default().size_full())
            .moves(move |cx| {
                let Some(body) = built.upgrade() else {
                    return Some(px(0.));
                };
                let body = body.read(cx);
                std::iter::once(&body.view)
                    .chain(&body.leading_slots)
                    .chain(&body.trailing_slots)
                    .map(|v| {
                        let v = v.read(cx);
                        (!v.scrolls_itself()).then(|| v.built_past())
                    })
                    .try_fold(Pixels::MAX, |least, past| Some(least.min(past?)))
            })
    }
}
impl Render for PanelBody {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The Project body replays its drawing between edge-mask changes.
        // Native surfaces retain their own frame callbacks.
        let native = self.view.read(cx).has_native()
            || self.leading_slots.iter().any(|s| s.read(cx).has_native())
            || self.trailing_slots.iter().any(|s| s.read(cx).has_native());
        let has_inline_slots = !self.leading_slots.is_empty() || !self.trailing_slots.is_empty();
        let thumb = self.thumb.clone();
        let scroller = div()
            .id(self.id.clone())
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.handle)
            // Heard before the scroller moves, which stops a step it uses up;
            // the thumb is told after. A list inside the panel that uses the
            // step up stops it before it gets here.
            .on_scroll_wheel(move |_, _, cx| {
                let thumb = thumb.clone();
                cx.defer(move |cx| thumb.update(cx, |thumb, cx| thumb.scrolled(cx)));
            })
            .scroll_edge_fade_y(px(pm_design::DOCK_SCROLL_FADE))
            .when(!native, |d| d.scroll_layer());
        if !has_inline_slots {
            return scroller
                .child(
                    self.view
                        .clone()
                        .cached(StyleRefinement::default().w_full().h(px(self.height))),
                )
                .into_any_element();
        }
        scroller
            .child(
                div()
                    .w_full()
                    .min_h(px(self.min_height))
                    .flex()
                    .flex_col()
                    .children(
                        self.leading_slots
                            .iter()
                            .map(|slot| div().w_full().flex_none().child(slot.clone())),
                    )
                    .child(
                        self.view
                            .clone()
                            .cached(StyleRefinement::default().w_full().h(px(self.height))),
                    )
                    .children(
                        self.trailing_slots
                            .iter()
                            .map(|slot| div().w_full().flex_none().child(slot.clone())),
                    ),
            )
            .into_any_element()
    }
}

/// What every agent gets to run with. Aero ships (it runs only on Powermove
/// inference, the Powermove account's Aerolite plan, and reaches it through
/// the network client); the development switch adds Settings › Providers:
/// the person's own keys behind the Keychain door. 2.0.6 attached the
/// network client only with the switch on, so Aero couldn't start in
/// shipped builds.
pub(crate) fn agent_environment(
    mut environment: pm_agents::launch::Environment,
    powermove: Option<Arc<dyn pm_agents::inference::PowermoveAccount>>,
    switch: bool,
    profile: std::path::PathBuf,
) -> (pm_agents::launch::Environment, Arc<pm_agents::account::Opener>) {
    environment.aero = Some(crate::mcp::aero_launcher());
    environment.powermove = powermove;
    crate::provider_keys::attach_network(&mut environment);
    environment.compatible = Some(Arc::new(crate::providers::Chat { profile }));
    // Settings › Providers' Keychain only with the switch on: with it off,
    // nothing new is read (P1-5).
    let open = if switch {
        crate::provider_keys::attach(&mut environment)
    } else {
        Arc::new(crate::platform::open_sign_in)
    };
    (environment, open)
}

#[cfg(test)]
mod agent_environment_tests {
    /// A shipping build (switch off) offers Aero with a network client to
    /// reach Powermove, and keeps the person's own keys and the shared OpenAI
    /// sign-in's broker off.
    #[test]
    fn shipping_builds_give_aero_a_network_client_and_keep_keys_off() {
        let dir = tempfile::tempdir().unwrap();
        let base = pm_agents::launch::Environment::current(dir.path().to_path_buf(), vec![], vec![]);
        let (env, _) = super::agent_environment(base, None, false, dir.path().to_path_buf());
        assert!(env.aero.is_some(), "Aero is offered");
        assert!(env.net.is_some(), "Aero can reach Powermove");
        assert!(env.providers(), "Aero's plan and models are read");
        assert!(!env.provider_keys(), "no Keychain, key broker or sign-in watcher");
        assert!(env.secrets.is_none());
    }
}

#[cfg(test)]
mod control_plane_bridge_tests {
    use super::{inspector_section_slot_order, is_control_plane_ext_op, parse_toolbar_override};
    use serde_json::json;

    #[test]
    fn inspector_section_slots_partition_and_order_deterministically() {
        assert_eq!(inspector_section_slot_order("inspector.section:top").0, 0);
        assert_eq!(
            inspector_section_slot_order("inspector.section:tool-defaults").0,
            0
        );
        assert_eq!(
            inspector_section_slot_order("inspector.section:composition").0,
            1
        );
        assert!(
            inspector_section_slot_order("inspector.section:top")
                < inspector_section_slot_order("inspector.section:tool-defaults")
        );
        assert!(
            inspector_section_slot_order("inspector.section:tool-defaults")
                < inspector_section_slot_order("inspector.section:composition")
        );
        assert!(
            inspector_section_slot_order("inspector.section:masks")
                < inspector_section_slot_order("inspector.section:custom")
        );
        assert!(
            inspector_section_slot_order("inspector.section:custom")
                < inspector_section_slot_order("inspector.section:bottom")
        );
    }

    #[test]
    fn control_plane_bridge_protects_settings_and_parses_toolbar_aliases() {
        assert!(pm_builtins::is_protected_surface("settings"));
        assert!(pm_builtins::is_protected_surface("SETTINGS"));
        assert!(!pm_builtins::is_protected_surface("inspector"));

        assert!(
            parse_toolbar_override(&json!({ "hidden": ["settings"] })).is_err(),
            "settings must stay visible in toolbar overrides"
        );
        let parsed = parse_toolbar_override(&json!({
            "order": ["select", "pen"],
            "toolSegments": ["text", "shape"],
            "customItems": [
                "space",
                { "type": "flexibleSpace", "zone": "trailing", "order": 1 },
                { "id": "ext-btn", "label": "Run" }
            ],
            "centered": [],
            "style": "unifiedCompact",
            "displayMode": "iconAndLabel",
            "visible": false
        }))
        .unwrap();
        assert_eq!(parsed.tool_segments, Some(vec!["text".into(), "shape".into()]));
        assert_eq!(parsed.custom_items.len(), 3);
        assert_eq!(parsed.centered, Some(Vec::new()));
        assert_eq!(parsed.style.as_deref(), Some("unifiedCompact"));
        assert_eq!(parsed.display_mode.as_deref(), Some("iconAndLabel"));
        assert_eq!(parsed.visible, Some(false));
        assert!(parse_toolbar_override(&json!({ "style": "invalidStyle" })).is_err());
        assert!(parse_toolbar_override(&json!({ "displayMode": "invalidMode" })).is_err());
        assert!(is_control_plane_ext_op("ext.tools.setDefaults"));
        assert!(is_control_plane_ext_op("ext.keymap.bind"));
        assert!(is_control_plane_ext_op("ext.panels.replace"));
        assert!(!is_control_plane_ext_op("ext.fs.readText"));
    }
}
