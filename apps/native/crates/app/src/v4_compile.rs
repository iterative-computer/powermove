//! Publication-time compilation of accepted surfaces into immutable render facts.
//! Runs on a worker. Render reads these facts; it never parses JSON or token paths.
use gpui::{Styled, *};
use pm_shell::{kit::Recipes as _, text::FieldPrefix};
use pm_design::{
    ControlMaterial, ControlStyleRegistry, ResolvedControlStyle, Tokens,
    look::{Host, Slot},
};
use pm_surface::{
    Id, Node, Surface,
    kit::{Component, Decoration, Panel},
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// One flattened lookup per token set. Rebuilt only when the theme changes.
pub struct TokenTable {
    pub tokens: Tokens,
    pub controls: ControlStyleRegistry,
    values: HashMap<String, Value>,
}
impl TokenTable {
    pub fn with_controls(tokens: Tokens, controls: ControlStyleRegistry) -> Self {
        fn flatten(prefix: String, value: Value, out: &mut HashMap<String, Value>) {
            if let Value::Object(map) = value {
                for (key, value) in map {
                    let path = if prefix.is_empty() {
                        key
                    } else {
                        format!("{prefix}.{key}")
                    };
                    flatten(path, value, out);
                }
            } else {
                out.insert(prefix, value);
            }
        }
        let mut values = HashMap::new();
        flatten(
            String::new(),
            serde_json::to_value(&tokens).expect("finite pm-design tokens"),
            &mut values,
        );
        Self {
            tokens,
            controls,
            values,
        }
    }
    fn resolve<'a>(&'a self, value: &'a Value) -> &'a Value {
        value
            .get("token")
            .and_then(Value::as_str)
            .map_or(value, |name| self.values.get(name).unwrap_or(&Value::Null))
    }
    pub(crate) fn number(&self, value: &Value) -> Option<f32> {
        self.resolve(value).as_f64().map(|n| n as f32)
    }
    fn color(&self, value: &Value) -> Option<u32> {
        match self.resolve(value) {
            Value::Number(n) => n.as_u64().map(|n| n as u32),
            Value::String(s) => parse_hex(s),
            _ => None,
        }
    }
}
/// A flag the kit's component set on its node (`metadata.pmKit`).
fn kit_flag(node: &Node, name: &str) -> bool {
    node.props
        .get("metadata")
        .and_then(|m| m.get("pmKit"))
        .and_then(|kit| kit.get(name))
        == Some(&Value::Bool(true))
}
/// A segmented control that is a cell's value: drawn as that well, so it is
/// as tall and as square as the wells beside it, which AppKit's capsule is not.
pub(crate) fn segmented_well(surface: &Surface, node: &Node) -> bool {
    Component::of(node) == Some(Component::SegmentedControl)
        && node
            .parent
            .and_then(|p| surface.node(p))
            .is_some_and(|p| p.props.get("data-pm-slot").and_then(Value::as_str) == Some("cell"))
}
/// `style` as a value well: its fill, its edge and its corners.
fn walled(style: StyleRefinement, t: &pm_design::Tokens) -> StyleRefinement {
    style.value_well(t, t.metrics.inner_radius)
}
/// Typed per-panel surface metadata shared by `v4_compile` and `v4_view`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelSpec {
    pub control_surface: &'static str,
    pub block_control_overrides: bool,
    pub keep_words: bool,
    pub timeline_outline: bool,
    pub agent_surface: bool,
    pub export_surface: bool,
    pub status_bar: bool,
    pub pinned_header: bool,
}

impl PanelSpec {
    pub fn of(panel: &str) -> Self {
        let base = Self {
            control_surface: "panel",
            block_control_overrides: false,
            keep_words: false,
            timeline_outline: false,
            agent_surface: false,
            export_surface: false,
            status_bar: false,
            pinned_header: false,
        };
        match panel {
            "inspector" | "layer-effects" => Self {
                control_surface: "inspector",
                ..base
            },
            "timeline" => Self {
                control_surface: "timeline",
                timeline_outline: true,
                pinned_header: true,
                ..base
            },
            "viewer" => Self {
                control_surface: "viewer",
                pinned_header: true,
                ..base
            },
            "agent" => Self {
                keep_words: true,
                agent_surface: true,
                ..base
            },
            "export" => Self {
                export_surface: true,
                ..base
            },
            "status-bar" => Self {
                status_bar: true,
                ..base
            },
            p if p.eq_ignore_ascii_case("settings") => Self {
                control_surface: "settings",
                block_control_overrides: true,
                ..base
            },
            _ => base,
        }
    }

    pub fn blocks_control_overrides(self, panel: &str) -> bool {
        self.block_control_overrides || pm_design::is_protected_ui_target(panel).is_some()
    }
}
pub fn parse_hex(text: &str) -> Option<u32> {
    let hex = text.strip_prefix('#')?;
    let value = u32::from_str_radix(hex.get(..6)?, 16).ok()?;
    Some(value)
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Events {
    pub click: bool,
    pub double_click: bool,
    pub context_menu: bool,
    pub pointer_down: bool,
    pub pointer_move: bool,
    pub pointer_up: bool,
    pub hover: bool,
    pub wheel: bool,
    /// Takes files dropped from Finder (`data-pm-drop="files"`), and the
    /// panel's own items dragged onto it.
    pub file_drop: bool,
    /// Takes items dragged from any panel (`data-pm-drop="items"`): an
    /// extension's timeline taking its browser's clips.
    pub item_drop: bool,
    /// `onResize`: told its size when it is laid out at a new one.
    pub resize: bool,
    /// Starts a drag of a panel item (`onDragStart`): onto the panel's own
    /// targets, the timeline or the viewer.
    pub drag_start: bool,
    pub key_down: bool,
}
impl Events {
    fn of(node: &Node) -> Self {
        let has = |name: &str| node.listeners.contains_key(name);
        Self {
            click: has("click"),
            double_click: has("doubleclick"),
            context_menu: has("contextmenu"),
            pointer_down: has("pointerdown"),
            pointer_move: has("pointermove"),
            pointer_up: has("pointerup"),
            hover: has("pointerenter") || has("pointerleave"),
            wheel: has("wheel"),
            file_drop: (has("drop") || has("dragover"))
                && node.props.get("data-pm-drop").and_then(Value::as_str) == Some("files"),
            resize: has("resize"),
            item_drop: (has("drop") || has("dragover"))
                && node.props.get("data-pm-drop").and_then(Value::as_str) == Some("items"),
            key_down: has("keydown"),
            drag_start: has("dragstart"),
        }
    }
    pub fn pointer(self) -> bool {
        self.pointer_down || self.pointer_move || self.pointer_up
    }
}
#[derive(Clone, Debug, Default)]
pub struct Ax {
    pub role: Option<Role>,
    pub label: Option<SharedString>,
    pub value: Option<SharedString>,
    pub disabled: bool,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
    /// Checked state of radios, checkboxes and pressed buttons.
    pub toggled: Option<Toggled>,
}
/// Facts that vary by kit component and have no generic style expression.
#[derive(Clone, Debug, Default)]
pub enum Kit {
    #[default]
    None,
    Check(bool),
    Swatch {
        color: Option<u32>,
        keyline: u32,
    },
    Progress(Option<f32>),
    ProgressRing(f32),
    Anchored {
        anchor: Option<Id>,
        point: Option<(f32, f32)>,
        dismiss: bool,
    },
    Gizmo {
        position: (f32, f32),
        size: f32,
        fill: u32,
        stroke: u32,
        keyline: f32,
        round: bool,
    },
    Banner {
        symbol: Option<(SharedString, f32, u32)>,
    },
    Secure,
    Disclosure {
        open: bool,
        always_show: bool,
    },
    /// A colour wheel: its red, green and blue, where they are neutral, and
    /// the limits of one channel.
    Wheel {
        rgb: [f64; 3],
        neutral: f64,
        range: [f64; 2],
        /// Its master's push from neutral, -1 to 1 of the master's range
        /// (shown on the wheel's bezel).
        master: Option<f64>,
        /// The master as its strip under the wheel sets it: its value and
        /// range, and the binding a drag there writes.
        master_strip: Option<(f64, [f64; 2], SharedString)>,
    },
    /// A curve editor: `[count, x0, y0, …]` and its channel's ink.
    Curve {
        values: Vec<f64>,
        channel: usize,
    },
    /// An easing curve `[x1, y1, x2, y2]`: the editor, or a thumbnail.
    Ease {
        curve: [f64; 4],
        thumbnail: bool,
        preview: Option<[f64; 4]>,
    },
    /// v1's point pad: the point (X, Y) and its bounds.
    Pad {
        point: [f64; 2],
        min: [f64; 2],
        max: [f64; 2],
    },
    /// v1's gradient bar: its ends (`0xRRGGBB`) and, when it has one, its
    /// midpoint and the midpoint's range.
    Ramp {
        start: u32,
        end: u32,
        midpoint: Option<f64>,
        range: [f64; 2],
    },
    /// A ramp of colour stops.
    Stops(crate::v4_ramp::Ramp),
}
#[derive(Clone, Debug)]
pub struct NodeView {
    /// The Effects list's own mark, set in italics.
    pub recipe_italic: bool,
    /// A hosted control in a row's value column: field high, on the row's
    /// drawn well (a pop-up has no bezel of its own there).
    pub well: bool,
    /// A text field inside a well its row draws (a colour's hex).
    pub bare: bool,
    /// One property's well, holding what it is edited with.
    pub cell: bool,
    /// The range a bar field's well stands for (`metadata.level`).
    pub level: Option<(f64, f64)>,
    /// A section's own heading: no wash under the pointer, which would stop
    /// short of the action beside it. Its chevron answers instead.
    pub still: bool,
    /// Stands in a cell: no well of its own.
    pub segment: bool,
    /// What the value is (an axis letter, a glyph), inside its well.
    pub prefix: Option<FieldPrefix>,
    /// `metadata.slim`: one of three wells on a line, in the small size.
    pub slim: bool,
    /// A text field for source text (`metadata.code`): the fixed-width
    /// face, no spelling or substitutions.
    pub code: bool,
    pub id: Id,
    pub parent: Option<Id>,
    pub children: Vec<Id>,
    pub component: Option<Component>,
    pub style: StyleRefinement,
    pub hidden: bool,
    pub word_ellipsis: bool,
    pub selection_ring_only: bool,
    pub control_role: bool,
    pub slot_root: bool,
    pub tooltip_when_truncated: bool,
    pub agent_folder: Option<(bool, u8)>,
    pub scroll_y: bool,
    /// `metadata.scrollEdge` (a colour token, the ground under the
    /// scroller): content past an edge fades out there, so a region with no
    /// scroller still says there is more (a sheet body).
    pub scroll_edge: Option<u32>,
    pub scroll_x: bool,
    pub semantic: Option<SharedString>,
    pub text: Option<SharedString>,
    pub symbol: Option<SharedString>,
    pub symbol_size: f32,
    pub vector_thumbnail: Option<std::sync::Arc<crate::vector_panels::Thumbnail>>,
    /// An audio effect's response or gain-reduction meter (`audioGraph`).
    pub audio_graph: Option<std::sync::Arc<crate::audio_graph::AudioGraph>>,
    pub spring_graph: Option<Arc<crate::spring_graph::SpringGraph>>,
    /// An `img`'s resource: an opaque key the host resolves (a Project
    /// panel thumbnail, `media_thumbs`), never a path.
    pub resource: Option<SharedString>,
    /// `metadata.fit: "contain"`: the picture shows whole, letterboxed;
    /// otherwise it covers the node.
    pub contain: bool,
    pub disabled: bool,
    pub events: Events,
    pub ax: Option<Ax>,
    pub tab_index: Option<isize>,
    pub title: Option<SharedString>,
    pub row_count: Option<usize>,
    pub native: Option<SharedString>,
    /// `<canvas surface="viewer.picture">`: the live picture's slot.
    pub picture: Option<crate::picture_slot::Look>,
    /// `<canvas surface="panel.slot">`: a panel of the editor, drawn here.
    pub slot: Option<crate::panel_slot::Slot>,
    /// `<canvas ops>`: what an extension draws in it (`v4_draw`).
    pub draw: Option<std::sync::Arc<[crate::v4_draw::Op]>>,
    pub kit: Kit,
    pub virtual_window: Option<pm_builtins::virtualization::Window>,
    /// What a dragged item is, for its drop targets (`metadata.item` as
    /// text: an Effects row's effect id).
    pub drag_item: Option<SharedString>,
    /// A virtual list whose items are each exactly its `itemSize` tall
    /// (`metadata.fixedItems`), so an item may fill its height.
    pub fixed_items: bool,
    pub is_plain_text: bool,
    /// A line of text led by a symbol (a warning's triangle): the glyph
    /// stands before the words, not over them.
    pub symbol_leads: bool,
    pub binding: Option<SharedString>,
    pub number: Option<NumberFacts>,
    pub local_change: bool,
    pub commit_on_release: bool,
    /// Escape reports an empty change, so a transient editor can close.
    pub cancel_change: bool,
    /// A click (1) or a double-click (2) here opens a text field
    /// (`opensField`): what is typed after it waits for that field.
    pub opens_field: Option<usize>,
    pub timeline_scrub: Option<(SharedString, SharedString)>,
    /// The timeline's layer name: a press there can lift into a reorder.
    pub timeline_layer_drag: Option<SharedString>,
    pub timeline_parent_pick: Option<SharedString>,
    /// A layer row switch (`threeD`, `visibility`, `lock`, `solo`, `shy`) that
    /// supports multi-select toggling and After Effects–style vertical drag painting.
    pub timeline_switch: Option<(pm_panel_timeline::LayerSwitch, SharedString)>,
    pub outline_column: bool,
    pub outline_first: Option<SharedString>,
    pub outline_window: Option<(usize, usize)>,
    pub outline_retained: bool,
    /// A number field's unit, drawn after the value in `muted` (language §5).
    pub unit: Option<SharedString>,
    /// `metadata.fixedWidthSample`: the node is at least as wide as this text in
    /// its own font, so a changing readout (timecode) never reflows its row.
    pub fixed_width: Option<SharedString>,
    /// `metadata.fitsLabels`: the node is at least as wide as the widest of
    /// these texts in its own font plus the room around it (its own
    /// horizontal padding and `metadata.fitsInsetToken`, its rows' indent),
    /// so none of a rail's names is cut (the Effects rail, PM-455).
    pub fits_labels: Option<(Arc<Vec<SharedString>>, f32)>,
    /// `data-pm-slot="body"`: the part of a sheet between its title and its
    /// actions, which gives way while the sheet's height changes.
    pub sheet_body: bool,
    /// `metadata.hoverGroup`: the host keeps whether the pointer is over
    /// this node (a row), and draws its hover itself: no publication.
    pub hover_group: bool,
    /// `metadata.hoverGroup: "rest"`: while the panel scrolls, the group
    /// under the pointer waits for it to rest, where a list's rows light as
    /// they pass.
    pub hover_waits: bool,
    /// `metadata.hoverStyle`: the group's look while hovered (its
    /// `background`), compiled as `style` is.
    pub hover_background: Option<gpui::Fill>,
    /// `metadata.hoverOnly` (`Some(true)`) or `metadata.hoverHide`
    /// (`Some(false)`): drawn only while, or only until, the nearest hover
    /// group holding it is hovered (a row's switch and the blank that keeps
    /// its column).
    pub hover_shows: Option<bool>,
    /// `metadata.pill`: the composer pill's split hover (`pm_shell::pill`).
    pub pill: Option<pm_shell::pill::Role>,
    /// `metadata.turn`: a chevron that springs half a turn to point up
    /// while `true` (its menu is open) and back when `false`.
    pub turn: Option<bool>,
    /// `metadata.disclose`: a disclosure's chevron (`chevron.right`) that
    /// springs a quarter turn to point down while `true` (open).
    pub disclose: Option<bool>,
    /// `metadata.reveal`: content a disclosure just opened springs in (it
    /// fades up from a little above its place) the first time it is drawn.
    pub reveal: bool,
    /// `metadata.runs`: one wrapped paragraph whose words differ in style
    /// (prose with bold, italic, code and links), drawn as one text.
    pub rich: Option<Rich>,
    pub control_style: Option<ResolvedControlStyle>,
}
/// A paragraph of styled runs. Each range carries [`Rich`] style bits.
#[derive(Clone, Debug, PartialEq)]
pub struct Rich {
    pub text: SharedString,
    pub runs: Arc<Vec<(std::ops::Range<usize>, u8)>>,
    pub links: Arc<Vec<(std::ops::Range<usize>, String)>>,
}
/// Validated destination for a clickable prose link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProseLink {
    /// `http://`, `https://`, or `mailto:` URL (percent-encoded / normalized).
    Web(String),
    /// `file://` URL, absolute path (`/…`), or home-relative path (`~/…`).
    /// Never passed to `NSWorkspace::openURL` directly; routed through
    /// [`crate::platform::open_local_link`].
    LocalFile(String),
    /// `timeline:0:12`: a moment of the composition on screen.
    Moment(String),
}

/// Where a time in prose is: `0:12`, `1:02:03`, `0:06.5`, and with four
/// fields the last counts frames, as the timeline's own timecode does.
pub fn moment_seconds(text: &str, fps: f64) -> Option<f64> {
    if text.split(':').count() == 4 {
        return pm_panel_timeline::v4::parse_timecode(text, fps);
    }
    let mut fields = text.split(':').rev();
    let seconds: f64 = fields.next()?.parse().ok()?;
    let (mut total, mut unit) = (seconds, 60.);
    for field in fields {
        total += f64::from(field.parse::<u32>().ok()?) * unit;
        unit *= 60.;
    }
    (total.is_finite() && total >= 0.).then_some(total)
}

pub fn classify_prose_link(href: &str) -> Option<ProseLink> {
    let trimmed = href.trim();
    if trimmed.is_empty() || trimmed.contains('\0') || trimmed.contains(['\r', '\n']) {
        return None;
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        return match parsed.scheme() {
            "https" | "http" => parsed.host_str().map(|_| ProseLink::Web(parsed.to_string())),
            "mailto" => (!parsed.path().is_empty()).then(|| ProseLink::Web(parsed.to_string())),
            "file" => parsed
                .to_file_path()
                .ok()
                .map(|_| ProseLink::LocalFile(trimmed.to_owned())),
            "timeline" => moment_seconds(parsed.path(), 30.)
                .map(|_| ProseLink::Moment(parsed.path().to_owned())),
            _ => None,
        };
    }
    if (trimmed.starts_with('/') && !trimmed.starts_with("//")) || trimmed.starts_with("~/") {
        return Some(ProseLink::LocalFile(trimmed.to_owned()));
    }
    None
}

fn safe_prose_link(href: &str) -> bool {
    classify_prose_link(href).is_some()
}
#[cfg(test)]
#[::core::prelude::v1::test]
fn times_in_prose_name_a_moment() {
    assert_eq!(
        classify_prose_link("timeline:0:06.5"),
        Some(ProseLink::Moment("0:06.5".into()))
    );
    assert_eq!(moment_seconds("0:06.5", 30.), Some(6.5));
    assert_eq!(moment_seconds("1:02:03", 30.), Some(3723.));
    assert_eq!(moment_seconds("00:00:12:15", 30.), Some(12.5));
    assert_eq!(moment_seconds("0:-6", 30.), None);
}
#[cfg(test)]
#[::core::prelude::v1::test]
fn prose_links_classify_web_mail_and_local_paths_safely() {
    assert_eq!(
        classify_prose_link("https://example.com/help"),
        Some(ProseLink::Web("https://example.com/help".into()))
    );
    assert_eq!(
        classify_prose_link("https://example.com/my docs"),
        Some(ProseLink::Web("https://example.com/my%20docs".into()))
    );
    assert_eq!(
        classify_prose_link("mailto:help@example.com"),
        Some(ProseLink::Web("mailto:help@example.com".into()))
    );
    assert_eq!(
        classify_prose_link("file:///Users/test/export.mp4"),
        Some(ProseLink::LocalFile("file:///Users/test/export.mp4".into()))
    );
    assert_eq!(
        classify_prose_link("/Users/test/Application Support/clip.mp4"),
        Some(ProseLink::LocalFile(
            "/Users/test/Application Support/clip.mp4".into()
        ))
    );
    assert_eq!(
        classify_prose_link("~/Powermove/notes.md:42"),
        Some(ProseLink::LocalFile("~/Powermove/notes.md:42".into()))
    );
    for bad in [
        "javascript:alert(1)",
        "timeline:later",
        "data:text/html,hi",
        "powermove://run",
        "file://evil.example/share/file",
        "//evil.example/share/file",
        "relative/path",
    ] {
        assert!(!safe_prose_link(bad), "expected {bad} to be rejected");
    }
}
impl Rich {
    pub const BOLD: u8 = 1;
    pub const ITALIC: u8 = 2;
    pub const CODE: u8 = 4;
    pub const LINK: u8 = 8;
    pub const TIME: u8 = 16;
    /// `[{t, b?, i?, c?, a?, at?}]`; plain runs need no style. Capped like any
    /// node text, so a runaway reply stays bounded.
    fn of(node: &Node) -> Option<Self> {
        let runs = node.props.get("metadata")?.get("runs")?.as_array()?;
        let (mut text, mut styled, mut links) = (String::new(), vec![], vec![]);
        for run in runs.iter().take(4096) {
            let Some(part) = run.get("t").and_then(Value::as_str) else {
                continue;
            };
            let on = |k: &str| {
                run.get(k)
                    .is_some_and(|v| v == &Value::Bool(true) || v == 1)
            };
            let bits = u8::from(on("b")) * Self::BOLD
                | u8::from(on("i")) * Self::ITALIC
                | u8::from(on("c")) * Self::CODE
                | u8::from(on("a")) * Self::LINK
                | u8::from(on("at")) * Self::TIME;
            let start = text.len();
            text.push_str(part);
            if let Some(href) = run
                .get("href")
                .and_then(Value::as_str)
                .filter(|h| safe_prose_link(h))
            {
                links.push((start..text.len(), href.to_owned()));
            }
            if bits != 0 && !part.is_empty() {
                styled.push((start..text.len(), bits));
            }
        }
        (!text.is_empty()).then(|| Self {
            text: text.into(),
            runs: Arc::new(styled),
            links: Arc::new(links),
        })
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NumberFacts {
    pub value: f64,
    pub step: f64,
    pub speed: f64,
    pub min: f64,
    pub max: f64,
    pub precision: Option<u32>,
    /// The most characters its well shows: decimals give way to them.
    pub chars: Option<usize>,
}
pub struct Prepared {
    pub panel: PanelSpec,
    pub nodes: HashMap<Id, NodeView>,
    pub semantics: HashMap<String, Id>,
    pub header: Option<Id>,
    pub has_keydown: bool,
    pub anchors: HashSet<Id>,
    /// Nodes containing a native view can't replay their own scroll layer.
    pub native_subtrees: HashSet<Id>,
    /// Only these nodes need an animation target on each frame.
    pub presences: Vec<(Id, bool)>,
    /// The clock button and its containing transport group.
    pub timeline_time: Option<(Id, Id)>,
    /// The controls of the timeline's head: the native level meter beside
    /// them stays clear of where they are drawn.
    pub head_controls: Vec<Id>,
    /// The Agent transcript's quotable text (no other panel has any).
    pub quotes: crate::v4_quote::Sources,
    /// A `<Viewer>` is in it: the live picture's slot.
    pub holds_picture: bool,
    /// The panels it places (`<Panel>`): each once, where it first stands.
    pub slots: Vec<(Id, crate::panel_slot::Slot)>,
}
impl NumberFacts {
    /// The shipped field's reading: the declared precision, else two places
    /// for fine steps, one under ten and none above; trailing zeros trimmed.
    /// Without a declared precision, a small value keeps two significant
    /// digits.
    pub fn text(self, value: f64) -> String {
        let mut places = self.precision.map_or(
            if self.step > 0. && self.step < 1. {
                2
            } else if value.abs() < 10. {
                1
            } else {
                0
            },
            |digits| digits as usize,
        );
        // A field without a declared precision keeps two significant digits
        // of a small value (fog density 0.002, not "0").
        if self.precision.is_none()
            && value != 0.
            && value.is_finite()
            && value.abs() * 10f64.powi(places as i32) < 10.
        {
            places = places.max(((-value.abs().log10()).ceil() as usize + 1).min(6));
        }
        let mut text = format!("{value:.places$}");
        while places > 0 && self.chars.is_some_and(|most| text.len() > most) {
            places -= 1;
            text = format!("{value:.places$}");
        }
        if places > 0 && text.contains('.') {
            text = text.trim_end_matches('0').trim_end_matches('.').to_owned();
        }
        if text == "-0" {
            text = "0".into();
        }
        text
    }
}
/// Whether a form of the window's own shows what is in `node`.
pub(crate) fn is_form(node: &Node) -> bool {
    node.props.get("metadata").is_some_and(|m| m["settingsLayout"] == "page")
}
fn in_form(surface: &Surface, node: &Node) -> bool {
    std::iter::successors(node.parent.and_then(|id| surface.node(id)), |on| {
        on.parent.and_then(|id| surface.node(id))
    })
    .any(is_form)
}
impl Prepared {
    pub fn new_for_panel(surface: Arc<Surface>, panel_name: &str, table: &TokenTable) -> Self {
        let spec = PanelSpec::of(panel_name);
        let panel = Panel::prepare(
            surface.clone(),
            &table.tokens,
            &Default::default(),
            None,
        );
        let mut axes: HashMap<Id, Ax> = panel
            .accessibility
            .nodes
            .iter()
            .map(|(id, n)| {
                (
                    id.0,
                    Ax {
                        role: (n.role() != Role::GenericContainer).then(|| n.role()),
                        label: n.label().map(|s| s.to_owned().into()),
                        value: n.value().map(|s| s.to_owned().into()),
                        disabled: n.is_disabled(),
                        selected: n.is_selected(),
                        expanded: n.is_expanded(),
                        toggled: n.toggled(),
                    },
                )
            })
            .collect();
        let mut nodes = HashMap::with_capacity(surface.nodes().len());
        let mut semantics = HashMap::new();
        let mut anchors = HashSet::new();
        let mut native_subtrees = HashSet::new();
        let mut presences = Vec::new();
        let mut has_keydown = false;
        let meta = if spec.timeline_outline {
            crate::builtins::timeline_style_metadata(&surface)
        } else {
            &Value::Null
        };
        let clip_styles = pm_panel_timeline::render::read_clip_styles(&meta["clipStyles"]);
        let timecode_style = pm_panel_timeline::render::TimecodeStyle::read(&meta["timecodeStyle"]);
        for node in surface.nodes().values() {
            // The window's own form shows these (`export_form`).
            if in_form(&surface, node) {
                continue;
            }
            let mut view = compile(&surface, panel_name, spec, node, &panel, table, axes.remove(&node.id));
            if spec.timeline_outline {
                if let Some(meta) = node.props.get("metadata") {
                    if let Some(id) = meta["timelineLayer"].as_str() {
                        let style = clip_styles.get(id);
                        let fill = style.and_then(|s| s.fill).or_else(||
                            meta["storedLabelColor"].as_str().and_then(|color| pm_panel_timeline::render::label_color(color, &table.tokens)));
                        if let Some(fill) = fill { view.style = view.style.bg(rgb(fill)); }
                        if meta["recipe"] == "kind-badge" {
                            if table.tokens.aqua() {
                                let (ground, ink) =
                                    kind_badge(meta["kind"].as_str().unwrap_or(""), &table.tokens);
                                if fill.is_none() { view.style = view.style.bg(rgb(ground)); }
                                view.style = view.style.text_color(rgb(ink)).shadow(badge_edge(&table.tokens));
                            }
                            if let Some(ink) = style.and_then(|s| s.text_color) { view.style = view.style.text_color(rgb(ink)); }
                            if let Some(badge) = style.and_then(|s| s.badge.as_ref()) {
                                view.symbol = Some(badge.clone().into());
                            }
                        }
                    }
                }
                if table.tokens.carbon() && selected_layer_control(&surface, node) {
                    // A switch that is off keeps the row's ink, held back.
                    let off = switched_off(node);
                    view.style = view.style.text_color(rgb(if off {
                        pm_design::mix(0x2f2d2c, table.tokens.colors.accent_text, 0.62)
                    } else {
                        table.tokens.colors.accent_text
                    }));
                }
                if table.tokens.aqua()
                    && node.props.get("attr").and_then(|m| m.get("symbol")).and_then(Value::as_str) == Some("pick.whip")
                    && table.tokens.carbon()
                    && node.parent.and_then(|p| surface.node(p)).is_some_and(|p| selected_layer_control(&surface, p))
                {
                    view.style = view.style.text_color(rgb(table.tokens.colors.accent_text));
                }
                if view.semantic.as_deref() == Some("timeline:time") {
                    if let Some(size) = timecode_style.size { view.style = view.style.text_size(px(size)); }
                    if let Some(weight) = timecode_style.weight { view.style = view.style.font_weight(FontWeight(weight)); }
                    if let Some(color) = timecode_style.color { view.style = view.style.text_color(rgb(color)); }
                    if let Some(background) = timecode_style.background { view.style = view.style.bg(rgb(background)); }
                }
            }
            if let Some(semantic) = &view.semantic {
                semantics.entry(semantic.to_string()).or_insert(node.id);
            }
            if let Kit::Anchored {
                anchor: Some(id), ..
            } = view.kit
            {
                anchors.insert(id);
            }
            // A control that opens a menu: the menu hangs from where it is.
            let metadata = node.props.get("metadata");
            if node.props.contains_key("aria-haspopup")
                || metadata.is_some_and(|m| m["menuAnchor"] == true)
                || view.level.is_some()
            {
                anchors.insert(node.id);
            }
            if let Some(kit) = metadata.and_then(|m| m.get("pmKit"))
                && kit["presence"] == true
            {
                presences.push((node.id, kit["closing"] != true));
            }
            if view.native.is_some() {
                let mut at = Some(node.id);
                while let Some(id) = at {
                    if !native_subtrees.insert(id) {
                        break;
                    }
                    at = surface.node(id).and_then(|n| n.parent);
                }
            }
            has_keydown |= view.events.key_down;
            nodes.insert(node.id, view);
        }
        // The timeline's display-link layer follows the actual GPUI layout.
        // The leading group is also the clip for a squeezed header.
        let timeline_time = semantics
            .get("timeline:time")
            .and_then(|&time| Some((time, nodes.get(&time)?.parent?)));
        if let Some((time, transport)) = timeline_time {
            anchors.extend([time, transport]);
        }
        let head_controls: Vec<Id> = match semantics.get("timeline:head").filter(|_| spec.timeline_outline) {
            Some(&head) => nodes
                .iter()
                .filter(|(_, view)| view.events.click || view.control_role)
                .filter(|(_, view)| {
                    std::iter::successors(view.parent, |id| nodes.get(id)?.parent).any(|id| id == head)
                })
                .map(|(&id, _)| id)
                .collect(),
            None => Vec::new(),
        };
        anchors.extend(&head_controls);
        let header = header(&surface);
        let quotes = if spec.agent_surface {
            crate::v4_quote::Sources::of(&surface, &nodes)
        } else {
            Default::default()
        };
        Self {
            holds_picture: nodes.values().any(|node| node.picture.is_some()),
            slots: nodes.values().fold(vec![], |mut slots: Vec<(Id, crate::panel_slot::Slot)>, node| {
                if let Some(slot) = &node.slot && !slots.iter().any(|(_, other)| other.panel == slot.panel) {
                    slots.push((node.id, slot.clone()));
                }
                slots
            }),
            panel: spec,
            quotes,
            presences,
            native_subtrees,
            nodes,
            semantics,
            header,
            has_keydown,
            anchors,
            timeline_time,
            head_controls,
        }
    }
    pub fn node(&self, id: Id) -> Option<&NodeView> {
        self.nodes.get(&id)
    }
}
/// The root's child the panel declares as its header (`data-pm-slot="header"`):
/// the shell shows it in the panel's header row.
fn header(surface: &Surface) -> Option<Id> {
    let root = surface
        .node(0)?
        .children
        .first()
        .and_then(|id| surface.node(*id))?;
    root.children.iter().copied().find(|id| {
        surface.node(*id).is_some_and(|node| {
            node.props.get("data-pm-slot").and_then(Value::as_str) == Some("header")
        })
    })
}
/// How the host presents an element (`data-pm-variant`).
pub fn variant(node: &Node) -> Option<&str> {
    node.props.get("data-pm-variant").and_then(Value::as_str)
}
/// The variant of node `id` of `surface`.
pub fn variant_of(surface: &Surface, id: Id) -> Option<&str> {
    surface.node(id).and_then(variant)
}
// Frame decoration belongs to the shell; authored controls keep their styling.
fn native_panel_root(style: &mut serde_json::Map<String, Value>, root: bool) {
    if root {
        for key in [
            "background",
            "backgroundColor",
            "border",
            "borderWidth",
            "borderColor",
            "borderTop",
            "borderBottom",
            "borderLeft",
            "borderRight",
            "borderTopWidth",
            "borderBottomWidth",
            "borderLeftWidth",
            "borderRightWidth",
            "borderRadius",
            "boxShadow",
            "margin",
            "marginTop",
            "marginBottom",
            "marginLeft",
            "marginRight",
        ] {
            style.remove(key);
        }
    }
}
/// The native pop-up's published title for hosts without AppKit slots.
fn popup_title(node: &Node) -> Option<SharedString> {
    let display = node
        .props
        .get("metadata")
        .and_then(|m| m.get("pmKit"))
        .and_then(|k| k.get("display"))
        .and_then(Value::as_str);
    let value = node.props.get("value");
    let selected = node
        .props
        .get("options")
        .and_then(Value::as_array)
        .and_then(|options| {
            options.iter().find_map(|option| {
                if Some(option) == value {
                    option.as_str()
                } else if value.is_some() && option.get("v") == value {
                    option.get("label").and_then(Value::as_str)
                } else {
                    None
                }
            })
        });
    display
        .or(selected)
        .or_else(|| value.and_then(Value::as_str))
        .map(|s| s.to_owned().into())
}

fn resolve_v4_control_style(
    panel_name: &str,
    spec: PanelSpec,
    node: &Node,
    component: Option<Component>,
    table: &TokenTable,
) -> Option<ResolvedControlStyle> {
    if (table.controls.is_empty() && node.r#type != "Glass") || spec.blocks_control_overrides(panel_name) {
        return None;
    }
    let node_id = node.props.get("id").and_then(Value::as_str);
    if let Some(id) = node_id
        && pm_design::is_protected_ui_target(id).is_some()
    {
        return None;
    }
    let panel_surface = spec.control_surface;
    let resolve = |class: &str, surface: &str, fallback_id: &str| -> Option<ResolvedControlStyle> {
        let id = node_id.unwrap_or(fallback_id);
        let r = table.controls.resolve(&table.tokens, class, surface, id);
        if r.has_override {
            return Some(r);
        }
        if id != fallback_id {
            let fallback = table
                .controls
                .resolve(&table.tokens, class, surface, fallback_id);
            if fallback.has_override {
                return Some(fallback);
            }
        }
        None
    };
    if node.r#type == "Glass" {
        let mut style = resolve("card", panel_surface, "v4.glass")
            .unwrap_or_else(|| ResolvedControlStyle::unmodified(&table.tokens));
        let material = node.props.get("material")
            .and_then(|v| serde_json::from_value::<ControlMaterial>(v.clone()).ok())
            .unwrap_or(ControlMaterial::LiquidGlass);
        style.default_material(material, &table.tokens);
        return Some(style);
    }
    let Some(comp) = component else {
        // Allow targeting any named V4 container/text node (e.g. `timeline:tabs`,
        // `timeline:head`, `viewer.bar`, `viewer.path`, `timeline:empty`) via
        // explicit control ID or matching wildcard/prefix entry.
        let id = node_id?;
        let has_targeted_rule = table.controls.controls.keys().any(|pat| {
            pat == id
                || pat
                    .strip_suffix(".*")
                    .is_some_and(|prefix| id.starts_with(prefix))
                || pat
                    .strip_suffix(":*")
                    .is_some_and(|prefix| id.starts_with(prefix))
                || pat
                    .strip_suffix('*')
                    .is_some_and(|prefix| !prefix.is_empty() && id.starts_with(prefix))
        });
        if !has_targeted_rule {
            return None;
        }
        let r = table.controls.resolve(&table.tokens, "container", panel_surface, id);
        return r.has_override.then_some(r);
    };
    match comp {
        Component::PushButton => resolve("button", panel_surface, "v4.button"),
        Component::SegmentedControl => resolve("segmented", panel_surface, "v4.segmented"),
        Component::Segment => resolve("segmented", panel_surface, "v4.segmented")
            .or_else(|| resolve("tab", panel_surface, "v4.segmented")),
        Component::Slider => resolve("slider", panel_surface, "v4.slider"),
        Component::Switch => resolve("switch", panel_surface, "v4.switch"),
        Component::Checkbox => resolve("checkbox", panel_surface, "v4.checkbox"),
        Component::Toggle => resolve("toggle", panel_surface, "v4.checkbox")
            .or_else(|| resolve("checkbox", panel_surface, "v4.checkbox")),
        Component::TextField | Component::SecureField | Component::NumberField => {
            resolve("input", panel_surface, "v4.input")
        }
        Component::PopUpButton => resolve("select", panel_surface, "v4.select")
            .or_else(|| resolve("popup", panel_surface, "v4.select")),
        Component::DisclosureButton => resolve("disclosure", panel_surface, "v4.disclosure"),
        Component::ListItem | Component::TreeItem => resolve("listItem", panel_surface, "v4.listItem"),
        Component::ToolbarItem => resolve("button", panel_surface, "v4.toolbarItem")
            .or_else(|| resolve("button", "panelHeader", "v4.toolbarItem")),
        Component::Banner => resolve("banner", panel_surface, "v4.banner"),
        Component::PopoverAnchor | Component::SheetAnchor | Component::ColourPopover => {
            resolve("popover", "popover", "v4.popover")
                .or_else(|| resolve("popover", panel_surface, "v4.popover"))
        }
        _ => None,
    }
}

/// A section at the start of a panel needs no divider against the header.
/// Follow body wrappers (including the inspector scroller) until there is
/// a preceding sibling, ignoring the header mounted separately by the shell.
fn starts_panel_body(surface: &Surface, node: &Node) -> bool {
    let mut id = node.id;
    while let Some(parent) = surface.node(id).and_then(|n| n.parent).and_then(|p| surface.node(p)) {
        if parent.children.iter().take_while(|&&child| child != id).any(|&child| {
            surface.node(child).is_some_and(|n| {
                n.props.get("data-pm-slot").and_then(Value::as_str) != Some("header")
            })
        }) {
            return false;
        }
        id = parent.id;
    }
    true
}

// The macOS dispatch worker has a small stack. Keep the temporary GPUI
// refinements for each phase out of the frame that calls apply().
#[inline(never)]
fn component_sheet(
    surface: &Surface, node: &Node, panel: &Panel, t: &Tokens,
    component: Option<Component>, inline_rename: bool, spec: PanelSpec,
) -> StyleRefinement {
    let mut sheet = StyleRefinement::default().flex().flex_col().min_w(px(0.));
    // `data-pm-variant="code"`: a command, a path, a tool's output, in the
    // monospaced face the app's code editors draw. "SF Mono" is no installed
    // family (text resolution falls back to the proportional face); the
    // editors fall back to Menlo, so code reads the same everywhere.
    if variant(node) == Some("code") {
        sheet = sheet.font_family("Menlo");
    }
    if node.id == 0 || node.parent == Some(0) {
        sheet = sheet.size_full();
    }
    if let Some(recipe) = panel.components.get(&node.id) {
        let radius = recipe.radius.unwrap_or(t.metrics.control_radius);
        sheet = match component {
            // Quiet source-list rows: selection and hover inset from the panel
            // edge by `gap`, text a further `gap` in (language §9 Lists).
            Some(Component::ListItem | Component::TreeItem) if variant(node) != Some("band") => {
                // Each row keeps its pitch (`row`), its highlight `list_gap`
                // shorter and centred in it: a hovered row and a selected one
                // never touch.
                sheet
                    .flex_row()
                    .items_center()
                    .min_h(px(t.metrics.row - t.metrics.list_gap))
                    .my(px(t.metrics.list_gap / 2.))
                    .mx(px(t.metrics.gap))
                    .px(px(t.metrics.gap))
                    .gap(px(t.metrics.gap))
                    // A selected or hovered row is never a square slab.
                    .rounded(px(radius))
            }
            // Band rows (the timeline outline) share their band with native
            // track rows: selection spans the whole row, as in After Effects.
            Some(Component::InspectorRow) => {
                let height = if spec.timeline_outline {
                    t.metrics.property_row
                } else {
                    t.metrics.inspector_row
                };
                sheet.flex_row().items_center().min_h(px(height))
            }
            Some(Component::ListItem | Component::TreeItem) => {
                sheet.flex_row().items_center().min_h(px(t.metrics.row))
            }
            // The drawn check stands on its row's middle line.
            Some(Component::Checkbox) => sheet.flex_row().items_center(),
            Some(Component::DisclosureButton) if kit_flag(node, "still")
                && kit_flag(node, "alwaysShowChevron") => sheet
                .flex_row()
                .justify_start()
                .items_center()
                .gap(px(t.metrics.gap))
                .pl(px(t.metrics.inset))
                .min_h(px(recipe.hit)),
            Some(Component::DisclosureButton) if kit_flag(node, "still") => sheet
                .flex_row_reverse()
                .justify_start()
                .items_center()
                .w_full()
                .gap(px(t.space.xs))
                .pl(px(t.metrics.inset))
                .min_h(px(recipe.hit)),
            // A section heading starts on the row-label inset; its chevron is
            // trailing and shows on hover or while collapsed (language §9).
            Some(Component::DisclosureButton) => sheet
                .flex_row_reverse()
                .justify_between()
                .items_center()
                .w_full()
                .gap(px(t.metrics.inner_radius))
                .px(px(t.metrics.inset))
                .min_h(px(recipe.hit))
                .rounded(px(radius)),
            Some(Component::ToolbarItem) => sheet
                .flex_row()
                .items_center()
                .justify_center()
                .min_w(px(recipe.hit))
                .min_h(px(recipe.hit))
                .rounded(px(radius)),
            // An inline name occupies the text's rectangle, without a
            // field well or the inset used by standalone form controls.
            Some(Component::TextField) if inline_rename => sheet.flex_row().items_center(),
            Some(
                Component::PopUpButton
                | Component::NumberField
                | Component::TextField
                | Component::SecureField,
            ) => sheet
                .flex_row()
                .items_center()
                .px(px(t.metrics.gap))
                .h(px(recipe.visual_height.unwrap_or(t.metrics.field)))
                .bg(rgb(recipe.background))
                .rounded(px(radius)),
            Some(Component::SegmentedControl) => sheet
                .flex_row()
                .p(px(recipe.track_padding.unwrap_or(0.)))
                .bg(rgb(recipe.background))
                .rounded(px(radius)),
            // Segments fill their track's height (stretch), concentric inside it.
            Some(Component::Segment) => sheet
                .flex_row()
                .items_center()
                .justify_center()
                .px(px(t.metrics.gap)),
            Some(Component::FormGroup) => sheet
                .bg(rgb(if t.aqua() { t.form_card() } else { recipe.background }))
                .rounded(px(t.metrics.group_radius))
                .overflow_hidden(),
            Some(Component::FormRow) => sheet
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(t.metrics.gap))
                .px(px(t.metrics.inset)),
            Some(Component::EmptyState) => sheet
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(t.metrics.gap)),
            Some(Component::List | Component::Tree) => sheet.flex_1(),
            // Sections stand a gap apart; the heading is a row of its own.
            // A ruled one is parted by a hairline across the panel instead.
            Some(Component::DisclosureGroup) if kit_flag(node, "ruled") => sheet
                .w_full()
                .pb(px(if kit_flag(node, "inert") { 0. } else { t.space.xs }))
                .border_t(px(if starts_panel_body(surface, node) { 0. } else { t.metrics.border }))
                .border_color(rgb(t.colors.hairline)),
            Some(Component::DisclosureGroup) => sheet.w_full().mt(px(t.metrics.gap)),
            // Indeterminate: a small spinner leads the label, as AppKit's
            // spinning indicator beside "Checking…"; determinate: a bar
            // under it.
            Some(Component::ProgressRow) if node.props.get("aria-valuenow").is_none() => {
                sheet.flex_row().items_center().gap(px(t.metrics.gap))
            }
            Some(Component::ProgressRow) => sheet.gap(px(t.metrics.inner_radius)).justify_center(),
            Some(Component::Banner) => sheet
                .flex_row()
                .items_center()
                .gap(px(t.metrics.gap))
                .p(px(t.metrics.gap))
                .bg(rgb(recipe.background))
                .rounded(px(t.metrics.control_radius)),
            Some(Component::ViewerOverlay) => sheet
                .absolute()
                .bottom(px(t.metrics.inset))
                .flex_row()
                .items_center()
                .gap(px(t.metrics.gap))
                .px(px(t.metrics.gap))
                .bg(rgb(t.colors.floating))
                .rounded(px(t.metrics.control_radius)),
            Some(Component::SheetAnchor | Component::PopoverAnchor | Component::ColourPopover) => {
                let mut floating = sheet
                    .bg(rgb(recipe.background))
                    .rounded(px(radius))
                    .p(px(t.metrics.inset))
                    .gap(px(t.metrics.gap));
                if let Some(width) = recipe.width {
                    floating = floating.w(px(width));
                }
                floating
            }
            _ => sheet,
        };
    }
    sheet
}

#[inline(never)]
fn control_material(
    mut sheet: StyleRefinement, t: &Tokens, node: &Node, panel_name: &str,
    component: Option<Component>, bare: bool, control_style: Option<&ResolvedControlStyle>,
) -> StyleRefinement {
    let selected = node.props.get("aria-selected") == Some(&Value::Bool(true))
        || node.props.get("state").and_then(|s| s.get("selected")) == Some(&Value::Bool(true));
    let segment_selected = component == Some(Component::Segment)
        && (selected
            || node.props.get("aria-checked") == Some(&Value::Bool(true))
            || node.props.get("aria-pressed") == Some(&Value::Bool(true))
            || node.props.get("selected") == Some(&Value::Bool(true)));
    let is_selected = selected || segment_selected;
    // The selection fill is the look's row family (`row.selected.fill`).
    if selected && node.props.get("metadata").and_then(|m| m.get("selectionRingOnly")) != Some(&Value::Bool(true)) {
        sheet = sheet.bg(rgb(t.look_ink(Slot::RowSelectedFill, Host::V4).rgb));
    }
    let header_id = node.props.get("id").and_then(Value::as_str);
    if let Some(cs) = control_style {
        sheet = sheet.rounded(px(cs.radius));
        if !bare && (!is_selected || cs.material.is_glass()) {
            sheet = pm_shell::kit::apply_material(sheet, cs);
        }
        if is_selected && let Some(sf) = cs.selected_fill {
            sheet = sheet.bg(rgb(sf));
        }
        if let Some(tc) = if is_selected {
            cs.active_text_color.or(cs.text_color)
        } else {
            cs.text_color
        } {
            sheet = sheet.text_color(rgb(tc));
        }
        if let Some(bc) = cs.border_color {
            sheet = sheet.border_color(rgb(bc));
        }
        if cs.border_width > 0.0 {
            sheet = sheet.border(px(cs.border_width));
        }
        if let Some(h) = cs.height {
            sheet = sheet.h(px(h)).min_h(px(h));
        }
        if let Some(px_val) = cs.padding_x {
            sheet = sheet.px(px(px_val));
        }
        if let Some(py_val) = cs.padding_y {
            sheet = sheet.py(px(py_val));
        }
        if let Some(g) = cs.gap {
            sheet = sheet.gap(px(g));
        }
        if let Some(fs) = cs.font_size {
            sheet = sheet.text_size(px(fs));
        }
        if let Some(fw) = cs.font_weight {
            sheet = sheet.font_weight(FontWeight(fw));
        }
        if (cs.opacity - 1.0).abs() > f32::EPSILON {
            sheet = sheet.opacity(cs.opacity);
        }
        if cs.shadow == Some(false) {
            sheet.box_shadow = None;
        }
    }
    if t.aqua() && !bare && control_style.is_none_or(|cs|
        cs.fill.is_none() && cs.selected_fill.is_none() && cs.shadow != Some(false)) {
        use pm_shell::kit::{control_edge, selection, well_edge, well_fill};
        let id = header_id.unwrap_or_default();
        let media_item = id.starts_with("media:") && node.props.get("metadata")
            .and_then(|m| m.get("selectionRingOnly")) == Some(&Value::Bool(false));
        // The Outliner's rows are the Project list's.
        let scene_item = component == Some(Component::TreeItem) && id.starts_with("outliner:");
        let row = media_item || scene_item || id.starts_with("media-group:") || id.starts_with("timeline:row:")
            || id.starts_with("timeline:heading:") || id.starts_with("fxbrowser:row:")
            || (matches!(panel_name, "assets" | "project" | "effects")
                && matches!(component, Some(Component::ListItem | Component::TreeItem)));
        if row {
            if selected {
                sheet = sheet.bg(selection(t, t.colors.selected_fill));
            }
            if !id.starts_with("timeline:row:") || id.starts_with("timeline:row:[\"layer\"") {
                if panel_name != "timeline" {
                    // Project's and Effects' rows lie flush on their panel.
                    sheet = sheet.shadow(pm_shell::kit::row_rule(t, false));
                } else if selected {
                    sheet = sheet.shadow(pm_shell::kit::selection_edges(t));
                } else {
                    sheet = sheet.shadow(pm_shell::kit::row_line(t));
                }
                if media_item || id.starts_with("media-group:") {
                    sheet = sheet.h(px(34.)).my(px(0.)).rounded(px(0.));
                } else if scene_item {
                    sheet = sheet.h(px(34.)).m(px(0.)).gap(px(0.)).rounded(px(0.));
                } else if id.starts_with("fxbrowser:row:") {
                    // The Project list's rows: ruled across the whole panel.
                    sheet = sheet.h(px(34.)).m(px(0.)).rounded(px(0.))
                        .pr(px(t.metrics.inset));
                    if id.starts_with("fxbrowser:row:group:") || id == "fxbrowser:row:recent" {
                        sheet = sheet.pl(px(t.metrics.inset));
                    }
                } else if id.starts_with("timeline:heading:") && t.carbon() {
                    sheet = sheet.bg(rgb(0x191615));
                }

            }
        } else if component == Some(Component::DisclosureGroup) && kit_flag(node, "ruled") {
            // A heading stands with its own values: the line is over it, and
            // the room is under them.
            if !kit_flag(node, "inert") {
                sheet = sheet.pb(px(t.space.md));
            }
        } else if id.starts_with("agent-")
            && node.props.get("metadata").and_then(|m| m.get("docked")) == Some(&Value::Bool(true)) {
            match id {
                "agent-composer" => {
                    sheet = sheet.bg(rgb(if t.carbon() { 0x201e1c } else { 0xffffff }));
                    let inset = 10.;
                    // The editor provides 7pt of its own inset. A single line
                    // occupies 32pt, and wrapped lines grow the same surface.
                    sheet = sheet.mx(px(inset)).mb(px(inset)).px(px(3.)).pt(px(4.))
                        .rounded(px(t.radius.nested(t.metrics.panel_radius, inset).max(8.)))
                        .border(px(0.)).shadow(pm_shell::kit::composer_edge(t));
                }
                "agent-options" => {
                    sheet = sheet.mt(px(8.)).mb(px(11.)).pl(px(3.)).pr(px(7.))
                        .gap(px(2.));
                }
                // The accent waits for something to send.
                "agent-send-face" if node.props.get("metadata")
                    .and_then(|m| m.get("lit")) != Some(&Value::Bool(true)) => {
                    sheet = sheet.rounded_full().bg(rgb(t.colors.field))
                        .text_color(rgb(if t.carbon() { 0xaeaeb7 } else { 0x57565a }))
                        .shadow(well_edge(t));
                }
                "agent-send-face" => {
                    sheet = sheet.rounded_full()
                        .bg(rgb(t.colors.accent))
                        .text_color(rgb(0xffffff));
                    sheet.box_shadow = None;
                }
                _ => {}
            }
        } else if id == "timeline:play" {
            sheet.background = None;
            sheet.box_shadow = None;
            sheet = sheet.size(px(t.metrics.hit));
        } else if id == "timeline:time" {
            sheet = sheet.px(px(9.)).min_w(px(109.)).w(px(109.))
                .rounded(px(6.)).h(px(t.metrics.hit));
            if component != Some(Component::TextField) {
                sheet.background = None;
                sheet.box_shadow = None;
            } else {
                sheet = sheet.bg(well_fill(t)).shadow(well_edge(t));
            }
        } else if matches!(id, "media-footer" | "outliner:footer") {
            sheet = sheet.h(px(42.)).px(px(12.));
            sheet = sheet.shadow(pm_shell::kit::row_rule(t, true));
        } else if matches!(id, "media-search" | "fxbrowser:search" | "outliner:search") {
            let fill = if t.carbon() { rgb(0x171413) } else { well_fill(t) };
            sheet = sheet.h(px(26.)).rounded(px(t.metrics.inner_radius)).bg(fill).shadow(well_edge(t));
        } else if segment_selected || matches!(id, "media-new-comp" | "outliner:original")
            || (selected && id.starts_with("timeline:tab:"))
            || (component == Some(Component::PushButton) && sheet.background.is_some()) {
            let base = if sheet.background == Some(rgb(t.colors.accent).into()) {
                t.colors.accent
            } else { t.colors.raised };
            sheet = sheet.bg(rgb(base)).shadow(control_edge(t));
            if id.starts_with("timeline:tab:") && panel_name == "viewer" {
                // The viewer names its composition; nothing is drawn round it.
                sheet.background = None;
                sheet.box_shadow = None;
            } else if id.starts_with("timeline:tab:")
                || matches!(id, "media-new-comp" | "outliner:original") {
                sheet = sheet.rounded(px(6.)).px(px(9.)).text_size(px(t.typography.body));
            }
        }
    }
    sheet
}

/// A kind badge's ground and ink: its strip's own tint, with the name's dark
/// shade on the light panel and a pale tint of the hue on the dark one.
pub(crate) fn kind_badge(kind: &str, t: &Tokens) -> (u32, u32) {
    let fill = pm_panel_timeline::render::Label::for_kind(kind).color(t);
    let ink = if t.scheme == pm_design::Scheme::Dark {
        pm_design::color::mix(fill, 0xffffff, 0.62)
    } else {
        t.strip(fill, pm_design::StripState::Rest).foreground
    };
    (fill, ink)
}

/// The light along a badge's top.
fn badge_edge(t: &Tokens) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba(if t.carbon() { 0xffffff26 } else { 0xffffff99 }).into(),
        offset: point(px(0.), px(1.)),
        blur_radius: px(0.),
        spread_radius: px(0.),
        inset: true,
    }]
}

/// A row's switch that is off: fx, motion blur, 3D, solo, shy.
fn switched_off(node: &Node) -> bool {
    let id = node.props.get("id").and_then(Value::as_str).unwrap_or("");
    let switch = ["effects", "motionBlur", "threeD", "solo", "shy"].iter()
        .any(|name| id.strip_prefix("timeline:").and_then(|id| id.strip_prefix(name))
            .is_some_and(|rest| rest.starts_with(':')));
    switch && node.props.get("aria-pressed") != Some(&Value::Bool(true))
        && node.props.get("active") != Some(&Value::Bool(true))
}

// The selected layer's name and switches share the same ink. Keep the
// individual switch states, rename field and property values independent.
fn selected_layer_control(surface: &Surface, node: &Node) -> bool {
    let Some(id) = node.props.get("id").and_then(Value::as_str) else { return false };
    let Some(control) = id.strip_prefix("timeline:").and_then(|id| id.split_once(':')) else {
        return false;
    };
    if !matches!(control.0, "name" | "disclosure" | "visibility" | "audio" | "lock"
        | "threeD" | "parent" | "solo" | "shy" | "effects" | "motionBlur") {
        return false;
    }
    let mut parent = node.parent.and_then(|id| surface.node(id));
    while let Some(row) = parent {
        if row.props.get("metadata").and_then(|m| m.get("nativeRow")).is_some() {
            return row.props.get("aria-selected") == Some(&Value::Bool(true));
        }
        parent = row.parent.and_then(|id| surface.node(id));
    }
    false
}

#[inline(never)]
fn timeline_geometry(
    mut sheet: StyleRefinement, id: &str, t: &Tokens,
) -> StyleRefinement {
    match id {
        _ if id.starts_with("timeline:link-field:matte:") => {
            sheet = sheet.w(px(80.)).flex_none().h(px(t.metrics.hit));
        }
        // The row's leading marks stand close, as one column of small ones.
        _ if t.aqua() && ["visibility:", "audio:", "solo:", "lock:", "disclosure:",
            "previous:", "key:", "next:", "locked-children:"].iter()
            .any(|name| id["timeline:".len().min(id.len())..].starts_with(name)) => {
            sheet = sheet.w(px(20.)).min_w(px(20.)).max_w(px(20.));
        }
        _ if id.starts_with("timeline:heading-gutter:") => {
            sheet = sheet.w(px(if t.aqua() { 89. } else { 94. })).flex_none();
        }
        _ if id.starts_with("timeline:key-nav:") => {
            sheet = if t.aqua() {
                sheet.w(px(82.)).flex_none().pl(px(8.))
            } else {
                sheet.w(px(90.)).flex_none().pl(px(2.))
            };
        }
        _ => {}
    }
    sheet
}

fn compile(
    surface: &Surface,
    panel_name: &str,
    spec: PanelSpec,
    node: &Node,
    panel: &Panel,
    table: &TokenTable,
    ax: Option<Ax>,
) -> NodeView {
    let t = &table.tokens;
    let component = Component::of(node);
    let inline_rename = component == Some(Component::TextField)
        && node.props.get("metadata").and_then(|m| m.get("inlineRename")) == Some(&Value::Bool(true));
    let mut style = surface.computed_style(node.id).unwrap_or_default();
    native_panel_root(&mut style, node.id == 0 || node.parent == Some(0));
    let mut hidden = style.get("display").and_then(Value::as_str) == Some("none");
    let sheet = component_sheet(surface, node, panel, t, component, inline_rename, spec);
    let mut compiled = apply(sheet, &style, table);
    // Wells in an inspector value column share it equally (Position X | Y)
    // whether or not they are leased native fields (language §9).
    let in_value_slot = node
        .parent
        .and_then(|p| surface.node(p))
        .is_some_and(|p| p.props.get("data-pm-slot").and_then(Value::as_str) == Some("value"));
    // One property's well (`cell`): its axes, its value or its menu and its
    // keyframe mark stand in it side by side, none with a well of its own.
    let in_cell = node
        .parent
        .and_then(|p| surface.node(p))
        .is_some_and(|p| p.props.get("data-pm-slot").and_then(Value::as_str) == Some("cell"));
    let slot_control = (in_value_slot || in_cell)
        && matches!(
            component,
            Some(
                Component::NumberField
                    | Component::TextField
                    | Component::PopUpButton
                    | Component::SegmentedControl
            )
        );
    if slot_control {
        compiled.sheet = compiled.sheet.flex_1().min_w(px(0.)).overflow_hidden();
    }
    // A colour is one well: its chip, then its hex, which draws no well of
    // its own.
    let siblings = |of: Option<Id>| -> Vec<Option<Component>> {
        of.and_then(|p| surface.node(p))
            .map(|p| {
                p.children
                    .iter()
                    .filter_map(|c| surface.node(*c))
                    .map(Component::of)
                    .collect()
            })
            .unwrap_or_default()
    };
    let joined = |of: Option<Id>| {
        let kinds = siblings(of);
        kinds.contains(&Some(Component::ColourWell)) && kinds.contains(&Some(Component::TextField))
    };
    let slot = node.props.get("data-pm-slot").and_then(Value::as_str);
    let in_colour = in_value_slot && joined(node.parent);
    // In an inspector value column a segmented control is a compact,
    // field-high track filling the column (above); its segments share it
    // equally (Align: three cells, as wide as the wells beside it) and stay
    // concentric (language §9). Standing for a cell's value it is that well,
    // with the edge and the glyph size of the wells beside it.
    let slot_of = |id: Option<Id>| {
        id.and_then(|p| surface.node(p))
            .and_then(|p| p.props.get("data-pm-slot"))
            .and_then(Value::as_str)
            .is_some_and(|slot| matches!(slot, "value" | "cell"))
    };
    let compact = match component {
        Some(Component::SegmentedControl) => in_value_slot || in_cell,
        Some(Component::Segment) => slot_of(node.parent.and_then(|p| surface.node(p)?.parent)),
        _ => false,
    };
    let own_well = |id: Option<Id>| {
        id.and_then(|c| surface.node(c)).is_some_and(|c| segmented_well(surface, c))
    };
    if compact {
        let inset = t.metrics.control_radius - t.metrics.inner_radius;
        compiled.sheet = if component == Some(Component::Segment) {
            compiled
                .sheet
                .flex_1()
                .px(px(t.metrics.gap))
                .rounded(px((t.metrics.inner_radius - inset).max(t.radius.xs)))
        } else {
            compiled
                .sheet
                .h(px(t.metrics.field))
                .p(px(inset))
                .gap(px(inset))
                .rounded(px(t.metrics.inner_radius))
        };
        if own_well(Some(node.id)) {
            compiled.sheet = walled(compiled.sheet.border(px(0.)), t);
        } else if own_well(node.parent) {
            let height = px(t.metrics.field - 2. * inset);
            compiled.sheet = compiled.sheet.px(px(0.)).min_w(px(0.)).h(height).min_h(height);
            compiled.symbol_size = Some(t.metrics.symbol_inline);
        }
    }
    // A host-menu trigger in the value column (Font, Fill) reads as a well.
    // Icon actions beside wells (Position's Pad) keep their hit square.
    let titled = !node.children.is_empty() || !node.text.is_empty();
    if (in_value_slot || in_cell) && titled && component == Some(Component::ToolbarItem) {
        compiled.sheet = compiled
            .sheet
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .h(px(t.metrics.field))
            .min_h(px(t.metrics.field))
            .px(px(t.metrics.gap));
        if !in_cell {
            compiled.sheet = walled(compiled.sheet, t);
        }
    } else if in_cell && component == Some(Component::ToolbarItem) {
        // A mark at a cell's end (keyframe, link): narrower than an action
        // of its own, so the value keeps the room.
        compiled.sheet = compiled
            .sheet
            .flex_none()
            .w(px(t.metrics.field - t.space.xs))
            .min_w(px(t.metrics.field - t.space.xs))
            .h(px(t.metrics.field))
            .min_h(px(t.metrics.field))
            .rounded(px(t.metrics.inner_radius));
    }
    // A colour well is a field-high square holding its chip; alone it is
    // a well itself, beside its hex it stands in the row's well.
    if component == Some(Component::ColourWell) {
        let side = px(t.metrics.field);
        compiled.sheet = compiled
            .sheet
            .flex_none()
            .flex_row()
            .items_center()
            .justify_center()
            .w(side)
            .min_w(side)
            .h(side)
            .min_h(side)
            .rounded(px(t.metrics.inner_radius));
        if in_cell {
            compiled.sheet.background = None;
        } else if !in_colour {
            compiled.sheet = walled(compiled.sheet, t);
        }
    }
    if in_cell && matches!(component, Some(Component::NumberField | Component::TextField | Component::PopUpButton)) {
        compiled.sheet.background = None;
        compiled.sheet.box_shadow = None;
        if node.r#type != "textarea" {
            compiled.sheet = compiled.sheet.h(px(t.metrics.field)).min_h(px(t.metrics.field));
        }
    }
    // Only as wide as its box: what follows stands a gap from it.
    if component == Some(Component::Checkbox) {
        compiled.sheet = compiled.sheet.flex_none().min_w(px(t.metrics.symbol_panel));
    }
    // The hex beside it draws no well of its own, with or without an editor
    // (a locked layer's hex is the dimmed value with no editor).
    if in_colour && component == Some(Component::TextField) {
        compiled.sheet.background = None;
        compiled.sheet.box_shadow = None;
    }
    let plain_cell = node.props.get("metadata").and_then(|m| m.get("plain")) == Some(&Value::Bool(true));
    if in_cell && component == Some(Component::Checkbox) {
        compiled.sheet = compiled.sheet.h(px(t.metrics.field)).min_h(px(t.metrics.field));
    }
    if in_cell && node.r#type == "text" {
        compiled.sheet = compiled
            .sheet
            .flex_1()
            .flex_row()
            .items_center()
            .h(px(t.metrics.field))
            .min_h(px(t.metrics.field));
    }
    let slim = slim(node);
    let prefix = node
        .props
        .get("metadata")
        .and_then(|m| m.get("prefix"))
        .and_then(|p| {
            let named = |key: &str| {
                p.get(key).and_then(Value::as_str).map(|s| SharedString::from(s.to_owned()))
            };
            named("text")
                .map(FieldPrefix::Text)
                .or_else(|| named("symbol").map(FieldPrefix::Symbol))
        });
    if prefix.is_some() {
        compiled.sheet = compiled.sheet.relative().pl(px(FieldPrefix::lead(t, slim)));
    }
    let in_row = node
        .parent
        .and_then(|p| surface.node(p))
        .is_some_and(|p| Component::of(p) == Some(Component::InspectorRow));
    // A row on its panel's grid: its name stands in the first of two equal
    // columns, its value and what trails it in the second.
    let in_columns = in_row
        && node
            .parent
            .and_then(|p| surface.node(p))
            .is_some_and(|p| kit_flag(p, "columns"));
    let has_slot = |row: &Node, name: &str| {
        row.children.iter().any(|c| {
            surface
                .node(*c)
                .is_some_and(|c| c.props.get("data-pm-slot").and_then(Value::as_str) == Some(name))
        })
    };
    let aside = t.metrics.symbol_inline + t.space.hair;
    // Layer, section, property: one tree step per level. Give the old
    // index gutter to the label while keeping the axis fields aligned.
    let hang = (t.metrics.hit - t.metrics.symbol_inline) / 2.;
    let property_indent = (if in_row {
        node.parent.and_then(|p| surface.node(p))
    } else {
        Some(node)
    }).and_then(|row| row.props.get("metadata")?.get("timelinePropertyDepth")?.as_u64())
        .map(|depth| t.metrics.gap + depth.min(4) as f32 * t.metrics.timeline_indent);
    if component == Some(Component::InspectorRow) && has_slot(node, "leading") {
        let left = property_indent.unwrap_or(t.metrics.inset - hang);
        compiled.sheet = compiled.sheet.pl(px(left.max(0.)));
    }
    match slot {
        // The gutter a row's keyframe mark stands in; a row with no mark
        // keeps it, so every label starts on one x.
        Some("leading") if in_row => {
            compiled.sheet = compiled
                .sheet
                .flex_none()
                .flex_row()
                .items_center()
                .justify_center()
                .w(px(t.metrics.hit))
                .mr(px(if property_indent.is_some() { 0. } else { t.space.hair }));
        }
        Some("label") if in_columns => {
            compiled.sheet = compiled.sheet.flex_1().min_w(px(0.));
        }
        Some("value") if in_columns => {
            compiled.sheet = compiled
                .sheet
                .flex_1()
                .flex()
                .flex_row()
                .items_center()
                .min_w(px(0.))
                .gap(px(t.space.md));
        }
        // A place on a panel's line (`Columns`), by how much it spans.
        Some("column") => {
            let span = node
                .props
                .get("metadata")
                .and_then(|m| m.get("span"))
                .and_then(Value::as_f64)
                .map_or(1., |span| span.clamp(1., 2.)) as f32;
            compiled.sheet = compiled.sheet.flex_1();
            compiled.sheet.flex_grow = Some(span);
        }
        // An icon at the end of a line of names, as tall as the names are: its
        // own press area reaches past them, so the line keeps its height.
        // An icon after a property's name. It is drawn in the room the name
        // leaves; its press area reaches a little past that.
        Some("aside") if in_row => {
            compiled.sheet = compiled
                .sheet
                .flex_none()
                .flex_row()
                .items_center()
                .justify_center()
                .mr(px(t.metrics.gap))
                .w(px(aside));
        }
        Some("names-action") => {
            compiled.sheet = compiled
                .sheet
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .h(px(t.typography.label));
            compiled.sheet.align_self = Some(AlignItems::Center);
        }
        // A row's label keeps its column and gives way first in a narrow
        // panel; the value takes the rest, never less than `value_column`.
        Some("label") if in_row => {
            if t.carbon() {
                compiled.sheet = compiled.sheet.text_color(rgb(0xc4c1c0));
            }
            let row = node.parent.and_then(|p| surface.node(p));
            let beside = row.is_some_and(|row| has_slot(row, "aside"));
            let property = row
                .and_then(|row| row.props.get("metadata"))
                .is_some_and(|m| m["propertyFields"] == true);
            let column = if property {
                // Properties' rows leave room for the icon after a name.
                t.metrics.label_column - t.metrics.hit
                    - if property_indent.is_some() { t.metrics.gap } else { 0. }
            } else {
                t.metrics.label_column
            };
            // Reserve two levels across adjacent rows. Deeper groups only
            // borrow spare label space, never the width of an axis field.
            let width = if let Some(left) = property_indent {
                let base = t.metrics.gap + t.metrics.kind_badge + 2. * t.metrics.timeline_indent;
                (t.metrics.label_column + base - left).max(column)
            } else {
                column - if beside { aside + t.metrics.gap } else { 0. }
            };
            compiled.sheet = compiled
                .sheet
                .flex_none()
                .flex_shrink(1.)
                .w(px(width))
                .min_w(px(t.metrics.hit))
                .pr(px(if beside { 0. } else if property { t.space.hair } else { t.metrics.gap }));
        }
        Some("label") => compiled.sheet = compiled.sheet.flex_1(),
        Some("value") => {
            let row = node
                .parent
                .and_then(|p| surface.node(p))
                .filter(|row| Component::of(row) == Some(Component::InspectorRow));
            let minimum = match row
                .and_then(|row| row.props.get("metadata")?.get("compactValue")?.as_str())
            {
                Some("field") => t.metrics.value_column / 2.,
                Some("menu") => t.metrics.value_column * 0.75,
                _ => t.metrics.value_column,
            };
            compiled.sheet = compiled
                .sheet
                .flex_1()
                .flex_row()
                .items_center()
                .min_w(px(minimum))
                .gap(px(t.metrics.inner_radius));
            // A row whose panel caps its value column (`valueMostToken`, a
            // metric) keeps label and control together on a wide panel.
            let most = row
                .and_then(|row| row.props.get("metadata")?.get("valueMostToken")?.as_str())
                .filter(|name| name.starts_with("metrics."))
                .and_then(|name| table.number(&serde_json::json!({ "token": name })));
            if let Some(most) = most {
                compiled.sheet = compiled.sheet.max_w(px(most));
            }
            if joined(Some(node.id)) {
                compiled.sheet = walled(
                    compiled.sheet.h(px(t.metrics.field)).gap(px(0.)).pr(px(t.metrics.gap)),
                    t,
                );
            }
        }
        Some("cell") => {
            // As tall as a multi-line editor in it; everything else is a
            // field high, so its marks stay on the first line.
            compiled.sheet = compiled
                .sheet
                .flex_row()
                .items_start()
                .relative()
                .min_w(px(0.))
                .min_h(px(t.metrics.field));
            if !plain_cell {
                compiled.sheet = walled(compiled.sheet, t);
            }
        }
        Some("trailing") => {
            compiled.sheet = compiled
                .sheet
                .flex_none()
                .w(px(t.metrics.hit))
                .items_center()
                .justify_center();
        }
        // What stands under a row (its expression, what is wrong with its
        // value): from edge to edge of the panel's grid.
        Some("detail") => {
            compiled.sheet = compiled
                .sheet
                .gap(px(t.space.hair))
                .px(px(t.metrics.inset))
                .pb(px(t.metrics.gap));
        }
        // A section's heading row: its title, and its action at the
        // trailing edge.
        Some("heading") => {
            compiled.sheet = compiled.sheet.flex_row().items_center().w_full();
        }
        Some("accessory") => {
            // A ruled section's actions end where its wells end.
            let ruled = node
                .parent
                .and_then(|p| surface.node(p)?.parent)
                .and_then(|p| surface.node(p))
                .is_some_and(|group| kit_flag(group, "ruled"));
            compiled.sheet = compiled
                .sheet
                .flex_none()
                .flex_row()
                .items_center()
                // By the edge of the icon that ends it, not of its press area.
                .pr(px(if ruled { t.metrics.inset - hang } else { t.metrics.gap }));
        }
        _ => {}
    }
    // `metadata.ruled`: a row of a list parted by grooves. A `group`'s stands
    // a shade above the rows it holds.
    if let Some(ruled) = node.props.get("metadata").and_then(|m| m.get("ruled")).and_then(Value::as_str) {
        compiled.sheet = compiled.sheet.shadow(pm_shell::kit::row_groove(t));
        if ruled == "group" && !row_selected(node) && compiled.sheet.background.is_none() {
            compiled.sheet = compiled.sheet.bg(pm_shell::kit::ink(t.colors.text, 0.022));
        }
    }
    let header_id = node.props.get("id").and_then(Value::as_str);
    let bare = inline_rename || (component == Some(Component::TextField) && in_colour);
    let control_style = resolve_v4_control_style(panel_name, spec, node, component, table);
    hidden |= control_style.as_ref().is_some_and(|cs| cs.hidden);
    let disabled = node.props.get("disabled") == Some(&Value::Bool(true))
        || control_style.as_ref().is_some_and(|cs| cs.disabled);
    compiled.sheet = control_material(compiled.sheet, t, node, panel_name, component, bare, control_style.as_ref());
    // Several actions that share one control (line up, flip).
    if node.props.get("metadata").and_then(|m| m.get("well")) == Some(&Value::Bool(true)) {
        compiled.sheet = walled(compiled.sheet, t);
    }
    // The badge of the layer that Properties shows, as on its timeline row.
    if !spec.timeline_outline
        && t.aqua()
        && let Some(meta) = node.props.get("metadata").filter(|m| m["recipe"] == "kind-badge")
    {
        let (ground, ink) = kind_badge(meta["kind"].as_str().unwrap_or(""), t);
        compiled.sheet = compiled.sheet.bg(rgb(ground)).text_color(rgb(ink)).shadow(badge_edge(t));
    }
    if spec.timeline_outline && let Some(id) = header_id {
        compiled.sheet = timeline_geometry(compiled.sheet, id, t);
    }
    let symbol = node
        .props
        .get("metadata")
        .and_then(|m| m.get("symbol").or_else(|| m.get("requiredSymbol")))
        .or_else(|| node.props.get("attr").and_then(|m| m.get("symbol")))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| SharedString::from(s.to_owned()));
    // Words written around values (`Marked {count} clips`) arrive as one
    // text node per piece: a text whose pieces are all plain words is one
    // run, drawn as React draws it, never a line per piece.
    let run: Option<String> = (node.r#type == "text" && !node.children.is_empty())
        .then(|| {
            node.children
                .iter()
                .map(|child| {
                    surface
                        .node(*child)
                        .filter(|c| c.r#type == "text" && c.props.is_empty() && c.children.is_empty())
                        .map(|c| c.text.as_str())
                })
                .collect::<Option<Vec<&str>>>()
        })
        .flatten()
        .map(|pieces| format!("{}{}", node.text, pieces.concat()));
    let words = run.as_deref().unwrap_or(&node.text);
    let symbol_leads = node.r#type == "text"
        && symbol.is_some()
        && (!node.text.is_empty() || !node.children.is_empty());
    let virtual_window = (node.r#type == "virtual-list")
        .then(|| {
            let count = node.props.get("count")?.as_u64()?;
            let range = node.props.get("range")?.as_array()?;
            let size = node
                .props
                .get("itemSize")
                .and_then(Value::as_f64)
                .or_else(|| {
                    // Any metric names the rows' height (a Settings card's
                    // rows are `metrics.form_row`).
                    let name = node
                        .props
                        .get("metadata")
                        .and_then(|m| m.get("rowHeightToken"))
                        .and_then(Value::as_str)?;
                    name.starts_with("metrics.")
                        .then(|| table.number(&serde_json::json!({ "token": name })))
                        .flatten()
                        .map(f64::from)
                })?;
            pm_builtins::virtualization::Window::new(
                count as usize,
                (
                    range.first()?.as_u64()? as usize,
                    range.get(1)?.as_u64()? as usize,
                ),
                size,
            )
            .ok()
        })
        .flatten();
    let meta = node.props.get("metadata");
    let hover_waits = meta.and_then(|m| m.get("hoverGroup")).and_then(Value::as_str) == Some("rest");
    let drag_item = meta
        .and_then(|m| m.get("item"))
        .and_then(Value::as_str)
        .map(|s| SharedString::from(s.to_owned()));
    let fixed_items = virtual_window.is_some()
        && meta.and_then(|m| m.get("fixedItems")) == Some(&Value::Bool(true));
    // The model's material colour is content. Its frame uses theme tokens.
    if let Some(swatch) = meta
        .and_then(|m| m.get("materialSwatch"))
        .and_then(Value::as_str)
        .and_then(parse_hex)
    {
        compiled.sheet = compiled.sheet.bg(rgb(swatch));
    }
    NodeView {
        slot_root: node.props.contains_key("data-pm-slot"),
        control_role: node.props.contains_key("aria-selected")
            || matches!(
                node.props.get("role").and_then(Value::as_str),
                Some("button" | "link" | "tab" | "option" | "menuitem" | "cell"
                    | "gridcell" | "row" | "listitem" | "treeitem")
            ),
        word_ellipsis: meta.is_some_and(|m| m["wordEllipsis"] == true),
        selection_ring_only: meta.is_some_and(|m| m["selectionRingOnly"] == true),
        tooltip_when_truncated: meta.is_some_and(|m| m["tooltipWhenTruncated"] == true),
        agent_folder: meta.and_then(|m| {
            let kit = m.get("pmKit")?;
            let open = kit["agentFolder"].as_bool()?;
            Some((open, kit["rows"].as_u64().unwrap_or_default().min(4) as u8))
        }),
        vector_thumbnail: meta.and_then(|m| m.get("vectorThumbnail"))
            .and_then(crate::vector_panels::Thumbnail::read)
            .map(std::sync::Arc::new),
        audio_graph: meta
            .and_then(|m| m.get("audioGraph"))
            .and_then(crate::audio_graph::AudioGraph::read)
            .map(std::sync::Arc::new),
        spring_graph: meta
            .and_then(|m| m.get("springGraph"))
            .and_then(crate::spring_graph::SpringGraph::read)
            .map(Arc::new),
        drag_item,
        fixed_items,
        well: slot_control
            && matches!(
                component,
                Some(Component::PopUpButton | Component::SegmentedControl)
            ),
        bare,
        cell: slot == Some("cell") && !plain_cell,
        level: level_of(node, component),
        still: kit_flag(node, "still"),
        segment: in_cell,
        prefix,
        slim,
        code: meta.and_then(|m| m.get("code")) == Some(&Value::Bool(true)),
        sheet_body: slot == Some("body"),
        hover_group: meta.and_then(|m| m.get("hoverGroup")) == Some(&Value::Bool(true)) || hover_waits,
        hover_waits,
        hover_background: meta
            .and_then(|m| m.get("hoverStyle"))
            .and_then(Value::as_object)
            .and_then(|hover| {
                apply(StyleRefinement::default(), hover, table)
                    .sheet
                    .background
            }),
        pill: meta
            .and_then(|m| m.get("pill"))
            .and_then(Value::as_str)
            .and_then(pm_shell::pill::Role::named),
        turn: meta.and_then(|m| m.get("turn")).and_then(Value::as_bool),
        disclose: meta
            .and_then(|m| m.get("disclose"))
            .and_then(Value::as_bool),
        reveal: meta.and_then(|m| m.get("reveal")) == Some(&Value::Bool(true)),
        hover_shows: if meta.and_then(|m| m.get("hoverOnly")) == Some(&Value::Bool(true)) {
            Some(true)
        } else if meta.and_then(|m| m.get("hoverHide")) == Some(&Value::Bool(true)) {
            Some(false)
        } else {
            None
        },
        fixed_width: meta
            .and_then(|m| m.get("fixedWidthSample"))
            .and_then(Value::as_str)
            .map(|s| s.to_owned().into()),
        fits_labels: meta
            .and_then(|m| m.get("fitsLabels"))
            .and_then(Value::as_array)
            .map(|labels| {
                let style = node.props.get("style");
                let side = |key: &str| {
                    style
                        .and_then(|s| s.get(key))
                        .and_then(|v| table.number(v))
                        .unwrap_or(0.)
                };
                let inset = meta
                    .and_then(|m| m.get("fitsInsetToken"))
                    .and_then(Value::as_str)
                    .and_then(|name| table.number(&serde_json::json!({ "token": name })))
                    .unwrap_or(0.);
                let labels = labels
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|label| SharedString::from(label.to_owned()))
                    .collect();
                (
                    Arc::new(labels),
                    side("paddingLeft") + side("paddingRight") + inset,
                )
            }),
        local_change: node.listeners.contains_key("change"),
        commit_on_release: node.listeners.contains_key("input")
            && node.listeners.contains_key("change")
            && meta
                .and_then(|m| m.get("commitOnRelease"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        cancel_change: meta
            .and_then(|m| m.get("cancelChange"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        opens_field: match meta.and_then(|m| m.get("opensField")).and_then(Value::as_str) {
            Some("click") => Some(1),
            Some("doubleClick") => Some(2),
            _ => None,
        },
        timeline_scrub: meta.and_then(|m| m.get("timelineScrub")).and_then(|t| {
            Some((
                SharedString::from(t.get("layer")?.as_str()?.to_owned()),
                SharedString::from(t.get("path")?.as_str()?.to_owned()),
            ))
        }),
        timeline_parent_pick: meta
            .and_then(|m| m.get("timelineParentPick"))
            .and_then(|t| t.get("layer"))
            .and_then(Value::as_str)
            .map(|layer| SharedString::from(layer.to_owned())),
        timeline_switch: header_id.and_then(|semantic| {
            let (switch, rest) = [
                ("timeline:motionBlur:", pm_panel_timeline::LayerSwitch::MotionBlur),
                ("timeline:threeD:", pm_panel_timeline::LayerSwitch::ThreeD),
                ("timeline:visibility:", pm_panel_timeline::LayerSwitch::Visible),
                ("timeline:lock:", pm_panel_timeline::LayerSwitch::Locked),
                ("timeline:solo:", pm_panel_timeline::LayerSwitch::Solo),
                ("timeline:shy:", pm_panel_timeline::LayerSwitch::Shy),
            ]
            .into_iter()
            .find_map(|(prefix, sw)| semantic.strip_prefix(prefix).map(|rest| (sw, rest)))?;
            let pm_panel_timeline::RowId::Layer(layer) =
                pm_panel_timeline::v4::parse_row(rest).ok()?
            else {
                return None;
            };
            Some((switch, SharedString::from(layer)))
        }),
        timeline_layer_drag: meta.and_then(|m| {
            // nativeRow already carries the collision-free layer identity.
            // Reuse it instead of adding another drag object to every row's
            // initial wire commit (which is bounded by the host argument quota).
            let layer = if let Some(drag) = m.get("timelineLayerDrag") {
                drag.get("layer")?.as_str()?.to_owned()
            } else {
                match pm_panel_timeline::v4::parse_row(m.get("nativeRow")?.as_str()?).ok()? {
                    pm_panel_timeline::RowId::Layer(id) => id,
                    _ => return None,
                }
            };
            Some(SharedString::from(layer))
        }),
        outline_column: meta.and_then(|m| m.get("nativeColumn")).is_some(),
        outline_retained: meta.and_then(|m| m.get("nativeRetained")).and_then(Value::as_bool).unwrap_or(false),
        outline_first: meta
            .and_then(|m| m.get("nativeFirstRow"))
            .and_then(Value::as_str)
            .map(|s| s.to_owned().into()),
        outline_window: meta
            .and_then(|m| m.get("nativeWindow"))
            .and_then(Value::as_array)
            .and_then(|w| Some((w.first()?.as_u64()? as usize, w.get(1)?.as_u64()? as usize))),
        id: node.id,
        parent: node.parent,
        children: if run.is_some() || is_form(node) {
            Vec::new()
        } else {
            node.children.clone()
        },
        component,
        style: compiled.sheet,
        hidden,
        // The native timeline scrolls its outline; a nested scroller would double it.
        // `scrollOwner` "child" (a virtual list inside scrolls) or "parent" (it
        // sits in a scroller of its own panel: Properties' Effects, PM-732).
        scroll_y: meta.and_then(|m| m.get("nativeFirstRow")).is_none()
            && !matches!(
                meta.and_then(|m| m.get("scrollOwner")).and_then(Value::as_str),
                Some("child" | "parent")
            )
            && (compiled.scroll_y
                || matches!(component, Some(Component::List | Component::Tree))
                || matches!(node.r#type.as_str(), "scroll" | "virtual-list")),
        scroll_edge: meta
            .and_then(|m| m.get("scrollEdge"))
            .and_then(|edge| table.color(&serde_json::json!({ "token": edge }))),
        scroll_x: compiled.scroll_x,
        semantic: header_id.map(|s| SharedString::from(s.to_owned())),
        text: if !words.is_empty() {
            // The mod's words (`pm.chrome.strings`); a conversation keeps its own.
            Some(if spec.keep_words {
                words.to_owned().into()
            } else {
                pm_shell::strings::apply(words).into_owned().into()
            })
        } else if component == Some(Component::PopUpButton) {
            popup_title(node)
        } else {
            None
        },
        rich: Rich::of(node),
        symbol,
        recipe_italic: node.props.get("metadata").and_then(|m| m.get("recipe")).and_then(Value::as_str)
            == Some("fx-mark"),
        symbol_size: compiled.symbol_size.unwrap_or(t.metrics.symbol_panel),
        resource: (node.r#type == "img")
            .then(|| node.props.get("resource").and_then(Value::as_str))
            .flatten()
            .map(|r| SharedString::from(r.to_owned())),
        contain: node
            .props
            .get("metadata")
            .and_then(|m| m.get("fit"))
            .and_then(Value::as_str)
            == Some("contain"),
        disabled,
        events: Events::of(node),
        ax,
        tab_index: node
            .props
            .get("tabIndex")
            .and_then(Value::as_i64)
            .map(|n| n as isize),
        title: node
            .props
            .get("title")
            .and_then(Value::as_str)
            .map(|s| s.to_owned().into()),
        row_count: node
            .props
            .get("metadata")
            .and_then(|m| m.get("totalRows").or_else(|| m.get("totalCount")))
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .or(virtual_window.map(|w| w.count)),
        native: matches!(node.r#type.as_str(), "canvas" | "frame")
            .then(|| node.props.get("surface").and_then(Value::as_str))
            .flatten()
            .or_else(|| is_form(node).then_some(crate::export_form::PAGE))
            .map(|s| s.to_owned().into()),
        picture: (node.r#type == "canvas"
            && node.props.get("surface").and_then(Value::as_str) == Some(crate::picture_slot::SURFACE))
            .then(|| crate::picture_slot::Look::read(meta)),
        slot: (node.r#type == "canvas"
            && node.props.get("surface").and_then(Value::as_str) == Some(crate::panel_slot::SURFACE))
            .then(|| crate::panel_slot::Slot::read(meta))
            .flatten(),
        draw: (node.r#type == "canvas")
            .then(|| crate::v4_draw::parse(node.props.get("ops"), &|v| table.color(v)))
            .flatten(),
        kit: kit(node, component, panel, table),
        virtual_window,
        is_plain_text: node.r#type == "text" && node.props.is_empty() && node.children.is_empty(),
        symbol_leads,
        binding: node
            .props
            .get("binding")
            .and_then(Value::as_str)
            .map(|s| s.to_owned().into()),
        unit: (component == Some(Component::NumberField))
            .then(|| node.props.get("unit").and_then(Value::as_str))
            .flatten()
            .filter(|u| !u.is_empty())
            // Spoken only: the value's mark says what it is (`quietUnit`).
            .filter(|_| node.props.get("metadata").and_then(|m| m.get("quietUnit")) != Some(&Value::Bool(true)))
            // Split wells (Position X | Y) keep their values whole: the pair's
            // units give way when any value and unit would not fit (the row names it).
            .filter(|u| {
                if slim {
                    let value = node.props.get("value").and_then(Value::as_f64).unwrap_or(0.);
                    return number_facts(node).text(value).chars().count() + u.chars().count() <= SLIM_CHARS;
                }
                let Some(slot) = node.parent.and_then(|p| surface.node(p)).filter(|slot| {
                    slot.props.get("data-pm-slot").and_then(Value::as_str) == Some("value")
                }) else {
                    return true;
                };
                let wells: Vec<&Node> = slot
                    .children
                    .iter()
                    .filter_map(|c| surface.node(*c))
                    .filter(|c| Component::of(c) == Some(Component::NumberField))
                    .collect();
                let budget = if wells.len() == 3 {
                    6
                } else {
                    SPLIT_WELL_CHARS
                };
                wells.len() < 2
                    || wells.iter().all(|w| {
                        let shown = w
                            .props
                            .get("value")
                            .and_then(Value::as_f64)
                            .map_or(0, |v| number_facts(w).text(v).chars().count());
                        shown + 1 + u.chars().count() <= budget
                    })
            })
            .map(|u| SharedString::from(u.to_owned())),
        number: (component == Some(Component::NumberField)).then(|| number_facts(node)),
        control_style,
    }
}
/// Characters a split value well shows at `body` size (half the value
/// column of a panel at its usual width, less a trailing control).
const SPLIT_WELL_CHARS: usize = 9;
/// A number field drawn as a bar (`metadata.level`): the range its well stands
/// for, filled to the value and pulled to a place in it.
fn level_of(node: &Node, component: Option<Component>) -> Option<(f64, f64)> {
    if component != Some(Component::NumberField) || node.props.get("metadata")?.get("level")? != true {
        return None;
    }
    let of = |key: &str| node.props.get(key).and_then(Value::as_f64);
    let (min, max) = (of("min")?, of("max")?);
    (min < max && of("value").is_some()).then_some((min, max))
}
/// Whether a list's row says it is chosen (`aria-selected`).
fn row_selected(node: &Node) -> bool {
    node.props.get("aria-selected") == Some(&Value::Bool(true))
}
pub(crate) fn number_facts(node: &Node) -> NumberFacts {
    let number = |key: &str, default| {
        node.props
            .get(key)
            .and_then(Value::as_f64)
            .unwrap_or(default)
    };
    NumberFacts {
        value: number("value", 0.),
        step: number("step", 1.),
        speed: number("speed", 0.5),
        min: number("min", -f64::MAX),
        max: number("max", f64::MAX),
        precision: node
            .props
            .get("precision")
            .and_then(Value::as_u64)
            .map(|n| n.min(9) as u32),
        chars: slim(node).then_some(SLIM_CHARS),
    }
}
/// Characters a third of the property fields shows, unit included.
const SLIM_CHARS: usize = 6;
fn slim(node: &Node) -> bool {
    node.props.get("metadata").and_then(|m| m.get("slim")) == Some(&Value::Bool(true))
}
/// A list of numbers (a grouped control's values); anything else is none.
fn numbers(value: Option<&Value>) -> Vec<f64> {
    value
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default()
}
fn kit(node: &Node, component: Option<Component>, panel: &Panel, table: &TokenTable) -> Kit {
    let t = &table.tokens;
    let decoration = panel.decorations.get(&node.id);
    let value = node.props.get("value");
    match component {
        Some(Component::Checkbox | Component::Toggle) => {
            Kit::Check(value.and_then(Value::as_bool).unwrap_or(false))
        }
        Some(Component::ColourWell) => Kit::Swatch {
            color: value.and_then(Value::as_str).and_then(parse_hex),
            keyline: t.colors.separator,
        },
        Some(Component::ProgressRow) if node.props.get("metadata").and_then(|m|m.get("pmKit")).and_then(|m|m.get("progressRing")).is_some() => Kit::ProgressRing(
            node.props.get("aria-valuenow").and_then(Value::as_f64).unwrap_or(0.).clamp(0.,1.) as f32,
        ),
        Some(Component::ProgressRow) => Kit::Progress(
            node.props
                .get("aria-valuenow")
                .and_then(Value::as_f64)
                .map(|n| n.clamp(0., 1.) as f32),
        ),
        Some(Component::SheetAnchor | Component::PopoverAnchor | Component::ColourPopover) => {
            let anchor = node.props.get("anchor");
            Kit::Anchored {
                anchor: anchor.and_then(Value::as_u64),
                point: anchor.and_then(|a| {
                    Some((a.get("x")?.as_f64()? as f32, a.get("y")?.as_f64()? as f32))
                }),
                dismiss: node.props.get("data-pm-dismiss-outside") == Some(&Value::Bool(true)),
            }
        }
        Some(Component::ViewerGizmo) => match decoration {
            Some(Decoration::ViewerGizmo(g)) => Kit::Gizmo {
                position: g.position.map_or((0., 0.), |(x, y)| (x as f32, y as f32)),
                size: g.size.value.unwrap_or(t.metrics.keyframe as f64) as f32,
                fill: g.fill,
                stroke: g.stroke,
                keyline: g.keyline.value.unwrap_or(t.metrics.border as f64) as f32,
                round: matches!(
                    g.kind,
                    pm_surface::kit::GizmoKind::Rotation | pm_surface::kit::GizmoKind::Anchor
                ),
            },
            _ => Kit::None,
        },
        Some(Component::Banner) => Kit::Banner {
            symbol: match decoration {
                Some(Decoration::Banner {
                    symbol_size,
                    symbol_color,
                    ..
                }) => node
                    .props
                    .get("metadata")
                    .and_then(|m| m.get("pmKit").or(Some(m)))
                    .and_then(|m| m.get("symbol"))
                    .and_then(Value::as_str)
                    .map(|s| {
                        (
                            SharedString::from(s.to_owned()),
                            *symbol_size,
                            *symbol_color,
                        )
                    }),
                _ => None,
            },
        },
        Some(Component::SecureField) => Kit::Secure,
        Some(Component::ColorWheel) => {
            let numbers = numbers(value);
            let option = |key: &str| {
                node.props
                    .get("metadata")
                    .and_then(|m| m.get("pmKit"))
                    .and_then(|k| k.get(key))
                    .and_then(Value::as_f64)
            };
            let neutral = option("neutral").unwrap_or(0.);
            let master = option("master").map(|m| {
                let span = if m >= neutral {
                    option("masterMax").unwrap_or(neutral + 1.) - neutral
                } else {
                    neutral - option("masterMin").unwrap_or(neutral - 1.)
                };
                ((m - neutral) / span.max(1e-9)).clamp(-1., 1.)
            });
            let master_strip = node
                .props
                .get("metadata")
                .and_then(|m| m.get("pmKit"))
                .and_then(|k| k.get("masterBinding"))
                .and_then(Value::as_str)
                .zip(option("master"))
                .map(|(binding, value)| {
                    (
                        value,
                        [
                            option("masterMin").unwrap_or(neutral - 1.),
                            option("masterMax").unwrap_or(neutral + 1.),
                        ],
                        SharedString::from(binding.to_owned()),
                    )
                });
            Kit::Wheel {
                rgb: std::array::from_fn(|i| numbers.get(i).copied().unwrap_or(neutral)),
                neutral,
                range: [option("min").unwrap_or(-1.), option("max").unwrap_or(1.)],
                master,
                master_strip,
            }
        }
        Some(component @ (Component::PointPad | Component::GradientBar)) => {
            let option = |key: &str| {
                node.props
                    .get("metadata")
                    .and_then(|m| m.get("pmKit"))
                    .and_then(|k| k.get(key))
            };
            let number =
                |key: &str, default: f64| option(key).and_then(Value::as_f64).unwrap_or(default);
            if component == Component::PointPad {
                let n = numbers(value);
                Kit::Pad {
                    point: [
                        n.first().copied().unwrap_or(0.),
                        n.get(1).copied().unwrap_or(0.),
                    ],
                    min: [number("minX", -100.), number("minY", -100.)],
                    max: [number("maxX", 100.), number("maxY", 100.)],
                }
            } else {
                let colour = |key: &str, default: u32| {
                    option(key)
                        .and_then(Value::as_str)
                        .and_then(parse_hex)
                        .unwrap_or(default)
                };
                Kit::Ramp {
                    start: colour("start", 0x000000),
                    end: colour("end", 0xffffff),
                    midpoint: value.and_then(Value::as_f64),
                    range: [number("min", 0.), number("max", 100.)],
                }
            }
        }
        Some(Component::RampEditor) => {
            let option = |key: &str| {
                node.props
                    .get("metadata")
                    .and_then(|m| m.get("pmKit"))
                    .and_then(|k| k.get(key))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.)
            };
            Kit::Stops(crate::v4_ramp::Ramp {
                stops: value
                    .and_then(|v| pm_fx_defs::handles::validate_stops(v).ok())
                    .unwrap_or_default(),
                blend: pm_fx_defs::ramp::Blend::from_value(option("blend")),
                picked: option("picked").max(0.) as usize,
            })
        }
        Some(Component::CurveEditor) => Kit::Curve {
            values: numbers(value),
            channel: node
                .props
                .get("metadata")
                .and_then(|m| m.get("pmKit"))
                .and_then(|k| k.get("channel"))
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .min(3) as usize,
        },
        Some(component @ (Component::EaseCurve | Component::EaseThumbnail)) => {
            let n = numbers(value);
            let at = |i: usize, default: f64| {
                n.get(i)
                    .copied()
                    .filter(|v| v.is_finite())
                    .unwrap_or(default)
            };
            Kit::Ease {
                curve: [at(0, 0.), at(1, 0.), at(2, 1.), at(3, 1.)],
                thumbnail: component == Component::EaseThumbnail,
                preview: node
                    .props
                    .get("metadata")
                    .and_then(|m| m.get("pmKit"))
                    .and_then(|m| m.get("preview"))
                    .and_then(|v| serde_json::from_value::<[f64; 4]>(v.clone()).ok())
                    .filter(|c| c.iter().all(|v| v.is_finite())),
            }
        }
        Some(Component::DisclosureButton) => Kit::Disclosure {
            open: node.props.get("aria-expanded") == Some(&Value::Bool(true)),
            always_show: node
                .props
                .get("metadata")
                .and_then(|metadata| metadata.get("pmKit"))
                .and_then(|kit| kit.get("alwaysShowChevron"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        },
        _ => Kit::None,
    }
}
struct Compiled {
    sheet: StyleRefinement,
    scroll_y: bool,
    scroll_x: bool,
    symbol_size: Option<f32>,
}
#[derive(Clone, Copy)]
enum Len {
    Px(f32),
    Fraction(f32),
}
impl From<Len> for Length {
    fn from(value: Len) -> Self {
        match value {
            Len::Px(n) => px(n).into(),
            Len::Fraction(n) => relative(n).into(),
        }
    }
}
fn length(value: &Value, table: &TokenTable) -> Option<Len> {
    let value = table.resolve(value);
    if let Some(n) = value.as_f64() {
        return Some(Len::Px(n as f32));
    }
    let text = value.as_str()?;
    if let Some(percent) = text.strip_suffix('%') {
        return percent.parse::<f32>().ok().map(|n| Len::Fraction(n / 100.));
    }
    text.strip_suffix("px")
        .unwrap_or(text)
        .parse()
        .ok()
        .map(Len::Px)
}
fn with<T>(
    e: StyleRefinement,
    value: Option<T>,
    apply: impl FnOnce(StyleRefinement, T) -> StyleRefinement,
) -> StyleRefinement {
    match value {
        Some(value) => apply(e, value),
        None => e,
    }
}
fn tracks(text: &str) -> Option<u16> {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("repeat(") {
        return rest.split(',').next()?.trim().parse().ok();
    }
    let count = text.split_whitespace().count();
    (count > 0).then_some(count as u16)
}
fn apply(mut e: StyleRefinement, style: &pm_surface::Props, table: &TokenTable) -> Compiled {
    if style.get("display").and_then(Value::as_str) == Some("flex")
        && !style.contains_key("flexDirection")
    {
        e = e.flex_row();
    }
    let mut scroll_y = false;
    let mut scroll_x = false;
    let mut symbol_size = None;
    for (key, raw) in style {
        let value = table.resolve(raw);
        let n = table.number(raw);
        let s = value.as_str();
        let len = length(raw, table);
        match key.as_str() {
            "display" => {
                if s == Some("grid") {
                    e = e.grid();
                }
            }
            "gridTemplateColumns" => {
                if let Some(count) = s.and_then(tracks).or(n.map(|n| n as u16)) {
                    e = e.grid_cols(count);
                }
            }
            "gridTemplateRows" => {
                if let Some(count) = s.and_then(tracks).or(n.map(|n| n as u16)) {
                    e = e.grid_rows(count);
                }
            }
            "gridColumn" => {
                if let Some(span) = s
                    .and_then(|s| s.strip_prefix("span "))
                    .and_then(|s| s.trim().parse().ok())
                    .or(n.map(|n| n as u16))
                {
                    e = e.col_span(span);
                }
            }
            "position" => {
                e = match s {
                    Some("absolute") => e.absolute(),
                    Some("relative") => e.relative(),
                    _ => e,
                };
            }
            "top" => e = with(e, len, |e, v| e.top(Length::from(v))),
            "left" => e = with(e, len, |e, v| e.left(Length::from(v))),
            "right" => e = with(e, len, |e, v| e.right(Length::from(v))),
            "bottom" => e = with(e, len, |e, v| e.bottom(Length::from(v))),
            "inset" => {
                let v: Length = match (s, len) {
                    (Some("fill"), _) => px(0.).into(),
                    (_, Some(v)) => v.into(),
                    _ => continue,
                };
                e = e.top(v).left(v).right(v).bottom(v);
            }
            "flexDirection" => {
                e = if s == Some("row") {
                    e.flex_row()
                } else {
                    e.flex_col()
                };
            }
            "flexWrap" => {
                e = if s == Some("wrap") {
                    e.flex_wrap()
                } else {
                    e.flex_nowrap()
                };
            }
            "alignItems" => {
                e = match s {
                    Some("center") => e.items_center(),
                    Some("end" | "flex-end") => e.items_end(),
                    Some("start" | "flex-start") => e.items_start(),
                    Some("baseline") => e.items_baseline(),
                    _ => e,
                };
            }
            "alignSelf" => {
                e = match s {
                    Some("center") => e.self_center(),
                    Some("end" | "flex-end") => e.self_end(),
                    Some("start" | "flex-start") => e.self_start(),
                    _ => e,
                };
            }
            "justifyContent" => {
                e = match s {
                    Some("center") => e.justify_center(),
                    Some("end" | "flex-end") => e.justify_end(),
                    Some("start" | "flex-start") => e.justify_start(),
                    Some("space-between") => e.justify_between(),
                    Some("space-around") => e.justify_around(),
                    _ => e,
                };
            }
            "gap" => {
                if let Some(n) = n {
                    e = e.gap(px(n));
                }
            }
            "columnGap" => {
                if let Some(n) = n {
                    e = e.gap_x(px(n));
                }
            }
            "rowGap" => {
                if let Some(n) = n {
                    e = e.gap_y(px(n));
                }
            }
            "padding" => e = with(e, n, |e, n| e.p(px(n))),
            "paddingLeft" => e = with(e, n, |e, n| e.pl(px(n))),
            "paddingRight" => e = with(e, n, |e, n| e.pr(px(n))),
            "paddingTop" => e = with(e, n, |e, n| e.pt(px(n))),
            "paddingBottom" => e = with(e, n, |e, n| e.pb(px(n))),
            "margin" => e = with(e, n, |e, n| e.m(px(n))),
            "marginLeft" => e = with(e, n, |e, n| e.ml(px(n))),
            "marginRight" => e = with(e, n, |e, n| e.mr(px(n))),
            "marginTop" => e = with(e, n, |e, n| e.mt(px(n))),
            "marginBottom" => e = with(e, n, |e, n| e.mb(px(n))),
            "height" => e = with(e, len, |e, v| e.h(Length::from(v))),
            "width" => e = with(e, len, |e, v| e.w(Length::from(v))),
            "minHeight" => e = with(e, len, |e, v| e.min_h(Length::from(v))),
            "minWidth" => e = with(e, len, |e, v| e.min_w(Length::from(v))),
            "maxHeight" => e = with(e, len, |e, v| e.max_h(Length::from(v))),
            "maxWidth" => e = with(e, len, |e, v| e.max_w(Length::from(v))),
            "aspectRatio" => {
                e.style().aspect_ratio = n.filter(|n| n.is_finite() && *n > 0.);
            }
            "flexGrow" => {
                if let Some(n) = n.filter(|n| *n > 0.) {
                    // Spare room in proportion to the factor (a Changes
                    // card's lane: each strip as long as its seconds).
                    e = e.flex_1().flex_grow(n);
                } else if n == Some(0.) {
                    // Takes no spare room (over a kit recipe's `flex_1`).
                    e = e.flex_grow(0.);
                }
            }
            "flexShrink" => {
                if n == Some(0.) {
                    e = e.flex_shrink_0();
                } else if n.is_some_and(|n| n > 0.) {
                    // Explicit, so a native control knows it may give way.
                    e = e.flex_shrink(1.);
                }
            }
            "flexBasis" => {
                if let Some(v) = len {
                    e = e.flex_basis(Length::from(v));
                }
            }
            "borderRadius" => e = with(e, n, |e, n| e.rounded(px(n))),
            "borderWidth" | "border" => e = with(e, n, |e, n| e.border(px(n))),
            "borderTopWidth" | "borderTop" => e = with(e, n, |e, n| e.border_t(px(n))),
            "borderBottomWidth" | "borderBottom" => e = with(e, n, |e, n| e.border_b(px(n))),
            "borderLeftWidth" | "borderLeft" => e = with(e, n, |e, n| e.border_l(px(n))),
            "borderRightWidth" | "borderRight" => e = with(e, n, |e, n| e.border_r(px(n))),
            "borderColor" => {
                if let Some(color) = table.color(raw) {
                    e = e.border_color(rgb(color));
                }
            }
            "opacity" => e = with(e, n, |e, n| e.opacity(n)),
            "fontSize" => e = with(e, n, |e, n| e.text_size(px(n))),
            "fontWeight" => e = with(e, n, |e, n| e.font_weight(FontWeight(n))),
            "lineHeight" => {
                if let Some(n) = n {
                    // Unitless leadings multiply the font size; larger values are points.
                    e = if n <= 4. {
                        e.line_height(relative(n))
                    } else {
                        e.line_height(px(n))
                    };
                }
            }
            "fontVariantNumeric" => {
                if s == Some("tabular-nums") {
                    e = e.font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])));
                }
            }
            "textOverflow" => {
                if s == Some("ellipsis") {
                    // One line fades out, as the timeline's names do; text
                    // that wraps ends in an ellipsis.
                    e = e
                        .text_fade(px(crate::timeline_surface::NAME_FADE))
                        .overflow_hidden();
                } else if s == Some("middle") {
                    // A command or a path keeps its start and its end.
                    e = e.text_ellipsis_middle().overflow_hidden();
                }
            }
            "textAlign" => {
                e = match s {
                    Some("center") => e.text_center(),
                    Some("right" | "end") => e.text_right(),
                    _ => e,
                };
            }
            "whiteSpace" => {
                if s == Some("nowrap") {
                    e = e.whitespace_nowrap();
                }
            }
            "color" => {
                if let Some(color) = table.color(raw) {
                    e = e.text_color(rgb(color));
                }
            }
            "background" | "backgroundColor" => {
                // A well is the ink's wash, whatever panel it stands on.
                if raw.get("token").and_then(Value::as_str) == Some("colors.field") {
                    e = e.bg(pm_shell::kit::well_fill(&table.tokens)).shadow(pm_shell::kit::well_edge(&table.tokens));
                } else if let Some(color) = table.color(raw) {
                    e = e.bg(rgb(color));
                }
            }
            "overflow" | "overflowY" | "overflowX" => {
                let scrolls = s == Some("auto") || s == Some("scroll");
                if scrolls {
                    scroll_y |= key != "overflowX";
                    scroll_x |= key == "overflowX";
                } else if s == Some("hidden") {
                    e = e.overflow_hidden();
                }
            }
            "symbolSize" => symbol_size = n,
            "cursor" => {
                e = match s {
                    Some("col-resize" | "ew-resize") => e.cursor_col_resize(),
                    Some("row-resize" | "ns-resize") => e.cursor_row_resize(),
                    Some("grab") => e.cursor_grab(),
                    Some("grabbing") => e.cursor_grabbing(),
                    Some("text") => e.cursor_text(),
                    Some("crosshair") => e.cursor_crosshair(),
                    _ => e,
                };
            }
            _ => {}
        }
    }
    Compiled {
        sheet: e,
        scroll_y,
        scroll_x,
        symbol_size,
    }
}

#[cfg(test)]
mod tests {
    #[::core::prelude::v1::test]
    fn a_small_number_keeps_its_digits_and_never_reads_zero() {
        let n = |step: f64, precision: Option<u32>| NumberFacts {
            value: 0.,
            step,
            speed: 1.,
            min: f64::NEG_INFINITY,
            max: f64::INFINITY,
            precision,
            chars: None,
        };
        // A third of a line has room for six: its decimals give way.
        let slim = NumberFacts { chars: Some(6), ..n(1., Some(2)) };
        assert_eq!(slim.text(463.27), "463.27");
        assert_eq!(slim.text(1463.27), "1463.3");
        assert_eq!(slim.text(-1463.27), "-1463");
        assert_eq!(slim.text(1234567.), "1234567");
        assert_eq!(n(0.01, None).text(0.002), "0.002");
        assert_eq!(n(0.01, None).text(0.0025), "0.0025");
        assert_eq!(n(0.01, None).text(0.06), "0.06");
        assert_eq!(n(0.01, None).text(0.4), "0.4");
        assert_eq!(n(1., None).text(45.), "45");
        assert_eq!(n(0.01, None).text(0.), "0");
        // A declared precision holds.
        assert_eq!(n(1., Some(1)).text(0.004), "0");
    }

    #[::core::prelude::v1::test]
    fn native_panel_frame_drops_only_root_decoration() {
        let authored = json!({"background":"#121212", "borderWidth":1, "borderLeft":2, "borderTop":1,
            "borderRadius":8, "margin":6, "padding":10, "gap":4});
        let mut root = authored.as_object().unwrap().clone();
        native_panel_root(&mut root, true);
        assert_eq!(
            root,
            json!({"padding":10,"gap":4}).as_object().unwrap().clone()
        );
        let mut control = authored.as_object().unwrap().clone();
        native_panel_root(&mut control, false);
        assert_eq!(control, authored.as_object().unwrap().clone());
    }
    #[::core::prelude::v1::test]
    fn agent_popup_titles_show_the_published_display_then_the_selected_option() {
        let mut node = Node {
            id: 1, r#type: "button".into(), parent: None, children: vec![],
            props: json!({"value":"opus","options":[{"v":"opus","label":"Opus 5.5 (1M context)"}],"metadata":{"pmKit":{"display":"Opus 5.5"}}}).as_object().unwrap().clone(),
            text: String::new(), listeners: Default::default(), input: None,
        };
        assert_eq!(popup_title(&node).as_deref(), Some("Opus 5.5"));
        node.props.remove("metadata");
        assert_eq!(popup_title(&node).as_deref(), Some("Opus 5.5 (1M context)"));
        node.props.remove("options");
        assert_eq!(popup_title(&node).as_deref(), Some("opus"));
    }
    use super::*;
    use serde_json::json;

    #[::core::prelude::v1::test]
    fn settings_scroll_popup_title_matches_the_native_selection() {
        let mut node = Node {
            id: 1,
            r#type: "button".into(),
            parent: None,
            children: vec![],
            props: json!({
                "value": "All Types",
                "options": [{"v": "All Types", "label": "All extension types"}],
                "metadata": {"pmKit": {"display": "All types"}}
            })
            .as_object()
            .unwrap()
            .clone(),
            text: String::new(),
            listeners: Default::default(),
            input: None,
        };
        assert_eq!(popup_title(&node).as_deref(), Some("All types"));
        node.props.remove("metadata");
        assert_eq!(popup_title(&node).as_deref(), Some("All extension types"));
        node.props.remove("options");
        assert_eq!(popup_title(&node).as_deref(), Some("All Types"));
    }

    #[::core::prelude::v1::test]
    fn number_fields_read_like_the_shipped_field() {
        let facts = |step: f64, precision: Option<u32>| NumberFacts {
            value: 0.,
            step,
            speed: 1.,
            min: f64::MIN,
            max: f64::MAX,
            precision,
            chars: None,
        };
        assert_eq!(facts(1., None).text(1370.272623), "1370");
        assert_eq!(facts(1., None).text(4.26), "4.3");
        assert_eq!(facts(0.01, None).text(0.5), "0.5");
        assert_eq!(facts(1., Some(2)).text(960.), "960");
        assert_eq!(facts(1., Some(2)).text(12.345), "12.35");
        assert_eq!(facts(1., Some(1)).text(-0.01), "0");
    }
    #[::core::prelude::v1::test]
    fn glass_nodes_follow_material_overrides_and_protection() {
        let mut table = TokenTable::with_controls(
            Tokens::new(pm_design::Scheme::Dark, Default::default()),
            ControlStyleRegistry::default(),
        );
        let node = Node {
            id: 1, r#type: "Glass".into(), parent: None, children: vec![],
            props: json!({"id":"review"}).as_object().unwrap().clone(),
            text: String::new(), listeners: Default::default(), input: None,
        };
        let material = |table: &TokenTable| resolve_v4_control_style("viewer", PanelSpec::of("viewer"), &node, None, table).unwrap().material;
        assert_eq!(material(&table), ControlMaterial::LiquidGlass);
        table.controls.set("review", serde_json::from_value(json!({"material":"flat"})).unwrap()).unwrap();
        assert_eq!(material(&table), ControlMaterial::Flat);
        assert!(resolve_v4_control_style("settings", PanelSpec::of("settings"), &node, None, &table).is_none());
        table.controls.reset(Some("review")).unwrap();
        assert_eq!(material(&table), ControlMaterial::LiquidGlass);
    }

    #[::core::prelude::v1::test]
    fn tokens_resolve_through_one_flat_table() {
        let tokens = Tokens::new(pm_design::Scheme::Dark, Default::default());
        let table = TokenTable::with_controls(tokens.clone(), ControlStyleRegistry::default());
        assert_eq!(
            table.number(&json!({"token":"metrics.row"})),
            Some(tokens.metrics.row)
        );
        assert_eq!(
            table.color(&json!({"token":"colors.text"})),
            Some(tokens.colors.text)
        );
        assert_eq!(table.number(&json!({"token":"metrics.nonsense"})), None);
    }
    #[::core::prelude::v1::test]
    fn grid_lengths_and_track_counts_compile() {
        let table = TokenTable::with_controls(
            Tokens::new(pm_design::Scheme::Light, Default::default()),
            ControlStyleRegistry::default(),
        );
        assert_eq!(tracks("repeat(3, 1fr)"), Some(3));
        assert_eq!(tracks("80px 1fr"), Some(2));
        let style = json!({"display":"grid","gridTemplateColumns":"repeat(4, 1fr)","position":"absolute","left":3,"opacity":0.5,"lineHeight":1.25,"fontVariantNumeric":"tabular-nums","textOverflow":"ellipsis","borderWidth":1,"overflowY":"auto"});
        let compiled = apply(
            StyleRefinement::default(),
            style.as_object().unwrap(),
            &table,
        );
        assert_eq!(compiled.sheet.display, Some(Display::Grid));
        assert_eq!(compiled.sheet.position, Some(Position::Absolute));
        assert_eq!(compiled.sheet.opacity, Some(0.5));
        assert!(compiled.sheet.text.font_features.is_some());
        assert!(compiled.scroll_y);
    }
}
