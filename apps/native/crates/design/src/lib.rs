//! Powermove Native's only styling source. Theme translation targets these semantic names.
//!
//! The system these values encode is `docs/native/design/language.md`; the
//! generated table in `docs/native/design/tokens.md` is checked against this file
//! by `tests/spec.rs`. Change a value here, then regenerate the table with
//! `PM_UPDATE_DESIGN_SNAPSHOT=1 cargo test -p pm-design`.
//!
//! One ink per appearance and a handful of OKLCH roles make every colour
//! ([`Colors::of`]); sizes come from one spacing scale and one radius scale
//! ([`Space`], [`Radii`]); text, edges and elevation are recipes ([`Text`],
//! [`Elevation`]); motion is springs ([`motion`]); the timeline's strips are a
//! drawn material ([`Strip`]).
pub mod color;
pub mod control_style;
pub mod corner;
pub mod dots;
pub mod look;
pub mod motion;
pub mod presets;
mod recipe;
pub mod settings;
pub mod sketch;
mod strip;
pub mod theme_override;
pub use color::mix;
use color::oklch;
pub use control_style::{
    ControlInventory, ControlInventoryEntry, ControlMaterial, ControlShape, ControlStyle,
    ControlStyleRegistry, MAX_COMPONENT_DEPTH, MAX_COMPONENT_NODES, ProtectedSurfaceEntry,
    ResolvedControlStyle, UiComponentKind, UiComponentMount, UiComponentOption, UiComponentSpec,
    UiMountMode, VALID_CONTROL_CLASSES, VALID_CONTROL_PRESETS, VALID_CONTROL_STYLE_KEYS,
    VALID_CONTROL_SURFACES, VALID_CONTROL_VARIANTS, VALID_MOUNT_PREFIXES, format_hex_color,
    is_protected_command, is_protected_ui_target, parse_hex_color,
};
pub use recipe::{Elevation, Shadow, Text, TextStyle};
use serde::{Deserialize, Serialize};
pub use settings::{Ink, PickerPalette, Settings, TextSize, TilePalette, Welcome, css, with_alpha};
pub use strip::{GLOW_REACH, GRID_FADE, Playhead, Strip, StripState, TrimGrip};
pub use theme_override::{ThemeOverride, TokenSchemaEntry};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scheme {
    Light,
    #[default]
    Dark,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accessibility {
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
    pub reduce_motion: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Colors {
    pub window: u32,
    pub panel: u32,
    pub panel_secondary: u32,
    pub viewer: u32,
    pub field: u32,
    pub floating: u32,
    pub hover: u32,
    pub separator: u32,
    pub text: u32,
    pub secondary: u32,
    pub muted: u32,
    /// Third text step: placeholders, shortcut hints, disabled labels and
    /// counts nobody has to read (`text` ink at `translucency.faint`).
    pub faint: u32,
    /// The raised neutral surface: the selected segment or tab, a neutral
    /// push button, a card. Drawn with `Elevation::Raised`. Never the accent.
    pub raised: u32,
    pub accent: u32,
    pub selected_text: u32,
    pub selected_fill: u32,
    /// Accent-tinted timeline layer selection, with a stronger hovered state.
    pub timeline_selected: u32,
    pub timeline_selected_hover: u32,
    /// Soft neutral fill: segmented tracks, search fields, quiet wells
    /// (`text` ink at `translucency.hover` over `panel`).
    pub fill: u32,
    /// Neutral on state: the selected tab or segment, a pressed toggle
    /// (`text` ink at `translucency.selected` over `panel`). Never the accent.
    pub fill_strong: u32,
    /// Opaque hairline for control and card edges (`text` ink at
    /// `translucency.edge` over `panel`; `separator` under Increase Contrast).
    pub hairline: u32,
    /// The Agent composer's Send circle while there is nothing to send: a
    /// dim neutral disc (`text` ink at half `translucency.hover` over
    /// `floating`).
    pub composer_send_idle: u32,
    /// Metadata on a selected row (`selected_fill`): ≥ 4.5:1 where `muted` is not.
    pub selected_secondary: u32,
    /// `danger` words on a selected row (`Missing`): ≥ 4.5:1 on `selected_fill`.
    pub selected_danger: u32,
    /// Keyboard focus ring on GPUI surfaces: neutral, never the accent (owner rule).
    pub focus: u32,
    /// Accent used as text or a thin mark on panels; meets 4.5:1 on `panel`.
    pub accent_text: u32,
    /// Opaque accent tint over `panel`: drop targets, the active snap guide bed.
    pub accent_wash: u32,
    /// A verified publisher's seal in the Store: the system blue, as v1.2.0's.
    pub verified: u32,
    pub danger: u32,
    pub warning: u32,
    pub success: u32,
    /// Badges drawn over media (duration, offline): always dark, drawn at
    /// `metrics.media_badge_opacity`.
    pub media_badge: u32,
    /// The viewer's ruler guides: a cyan (the accent marks selection handles
    /// there), deeper in the light appearance, where they also cross the
    /// light surround.
    pub viewer_guide: u32,
    /// The viewer's grid: a light neutral over the picture, drawn at
    /// `translucency.line`.
    pub viewer_grid: u32,
    /// Red channel scope trace; data colour drawn with dark-scheme viewer tokens.
    pub scope_red: u32,
    /// Green channel scope trace; data colour drawn with dark-scheme viewer tokens.
    pub scope_green: u32,
    /// Blue channel scope trace; data colour drawn with dark-scheme viewer tokens.
    pub scope_blue: u32,
    /// A colour channel's ink on panels, per appearance: a red, green or
    /// blue curve and channel values in the Color panel.
    pub channel_red: u32,
    pub channel_green: u32,
    pub channel_blue: u32,
    /// Clip and layer label fills. Text on them is `text`.
    pub labels: Labels,
    /// The welcome window's stage art: the ground left of the window and
    /// the orange field's light and deep ends (the same in both appearances).
    pub welcome_ground: u32,
    pub welcome_field_light: u32,
    pub welcome_field_deep: u32,
    /// Anthropic's mark colour, for the Claude Code mark.
    pub brand_claude: u32,
    /// Pure white: marks drawn over the welcome field.
    pub white: u32,
    pub export_ink: u32,
    pub export_success: u32,
    pub export_action: u32,
    /// Pure black: veils and a clear window's backing.
    pub black: u32,
}
/// Eight label colours, in menu order. Fills are muted so artwork stays the loudest thing on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Labels {
    pub blue: u32,
    pub violet: u32,
    pub orange: u32,
    pub red: u32,
    pub yellow: u32,
    pub green: u32,
    pub teal: u32,
    pub gray: u32,
}
impl Labels {
    pub const NAMES: [&'static str; 8] = [
        "blue", "violet", "orange", "red", "yellow", "green", "teal", "gray",
    ];
    pub fn all(&self) -> [u32; 8] {
        [
            self.blue,
            self.violet,
            self.orange,
            self.red,
            self.yellow,
            self.green,
            self.teal,
            self.gray,
        ]
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TypeScale {
    pub minimum: f32,
    pub body: f32,
    pub label: f32,
    pub title: f32,
    pub display: f32,
    /// Running prose: agent replies, sheet explanations, Settings descriptions.
    pub reading: f32,
    /// Sheet, Settings pane and empty-state headings.
    pub heading: f32,
    /// Transport and timeline timecode (SF Pro, tabular figures, medium).
    pub timecode: f32,
    pub regular_weight: f32,
    pub medium_weight: f32,
    /// The emphasis weight panels use for their titles and section headings:
    /// medium, the kit's Title weight (weight is not the hierarchy).
    pub semibold_weight: f32,
    /// Heading and Display, the only semibold text.
    pub display_weight: f32,
    pub export_label: f32,
    pub export_name: f32,
    pub export_title: f32,
    /// Line height multipliers. Leading is a multiplier, never a point size.
    pub dense_leading: f32,
    pub reading_leading: f32,
    pub text_optical_size: f32,
    pub display_optical_size: f32,
    /// Tracking (pt) of `heading` and `display`: large type is set tighter.
    /// Text sizes use the system font's own tracking table.
    pub heading_tracking: f32,
    pub display_tracking: f32,
}
/// The spacing scale. Every gap, padding and inset is one of these steps.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Space {
    pub hair: f32,
    pub xs: f32,
    pub sm: f32,
    pub md: f32,
    pub lg: f32,
    pub xl: f32,
    pub xxl: f32,
    pub section: f32,
}
/// The radius scale: multiples of `base`. A nested corner is its parent's
/// radius minus the inset between them, and never below `sm`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Radii {
    pub base: f32,
    /// Checkbox, kind badge, keyline details (base).
    pub xs: f32,
    /// Wells, segments, menu rows: the smallest corner a control gets (base × 1.5).
    pub sm: f32,
    /// Controls: buttons, fields, tabs, pill tracks (base × 2).
    pub md: f32,
    /// Panels, cards, menus (base × 3).
    pub lg: f32,
    /// Popovers, sheets, the palette (base × 4).
    pub xl: f32,
    /// The window's own corner on macOS 26 and later (system-owned).
    pub window: f32,
    /// Continuous-corner smoothing for `lg` and larger surfaces (0–1). Small
    /// controls stay circular so nested corners match.
    pub smoothing: f32,
}
impl Radii {
    fn new(base: f32) -> Self {
        Self {
            base,
            xs: base,
            sm: base * 1.5,
            md: base * 2.,
            lg: base * 3.,
            xl: base * 4.,
            window: 26.,
            smoothing: 0.6,
        }
    }
    /// The corner of a surface nested `inset` inside one of radius `outer`.
    pub fn nested(&self, outer: f32, inset: f32) -> f32 {
        (outer - inset).max(self.sm)
    }
    /// The corner of an edge standing `gap` outside a surface of radius
    /// `inner` (a selection ring's inner edge): `nested` the other way, so
    /// `nested(around(r, gap), gap) == r` for every `r` from `sm` up.
    pub fn around(&self, inner: f32, gap: f32) -> f32 {
        inner + gap
    }
}
fn default_status_workspace_symbol() -> f32 {
    10.
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    pub gap: f32,
    pub inset: f32,
    pub panel_radius: f32,
    pub control_radius: f32,
    pub capsule_radius: f32,
    pub header: f32,
    pub row: f32,
    pub status: f32,
    pub toolbar: f32,
    /// A plain window's title bar band (Settings, Export): content starts below it.
    pub titlebar: f32,
    pub toolbar_title_width: f32,
    pub toolbar_title_line: f32,
    pub control: f32,
    /// Compact composition tab geometry.
    pub comp_tab_height: f32,
    pub comp_tab_leading: f32,
    pub comp_tab_trailing: f32,
    pub comp_tab_close: f32,
    pub comp_tab_gap: f32,
    pub comp_tab_content_gap: f32,
    /// Space between docked panels, and between them and the window edge.
    pub dock_gap: f32,
    /// Sidebar width of full-window screens (Home, Settings).
    pub sidebar: f32,
    pub border: f32,
    pub min_panel: f32,
    /// How far a dock divider's grab reaches into the panels on each side
    /// of its gap: the gap alone is too thin to find by hand.
    pub splitter_reach: f32,
    pub min_center: f32,
    pub keyboard_step: f32,
    pub drag_threshold: f32,
    /// How far a panel's header or tab travels before it is dragged (the
    /// original app's 5 pt).
    pub panel_drag_threshold: f32,
    /// The least height of a docked panel (the original app's 88 pt floor).
    pub panel_least: f32,
    /// A side column's narrowest and widest (the original app's 200–760 pt).
    pub column_least: f32,
    pub column_most: f32,
    /// A percentage beside what it qualifies: a colour's opacity in its well.
    pub percent_field: f32,
    /// The timeline's dock is at least this tall and leaves this much above it.
    pub band_least: f32,
    pub band_room: f32,
    /// Drop strips along the docking area's edges where no dock stands yet:
    /// the side ones' width and the bottom one's height.
    pub edge_strip: f32,
    pub edge_strip_bottom: f32,
    /// How far outside a dock a dragged panel still drops into it.
    pub dock_reach: f32,
    /// How far a splitter between two panels moves before it resizes.
    pub splitter_dead_zone: f32,
    /// The glow that follows the pointer along a splitter: its length and
    /// thickness.
    pub splitter_glow: f32,
    pub splitter_glow_width: f32,
    pub window_width: f32,
    pub window_height: f32,
    pub min_width: f32,
    pub min_height: f32,
    pub palette_width: f32,
    pub palette_height: f32,
    pub field_menu_width: f32,
    pub field_menu_height: f32,
    /// The Agent chooser popover (PM-727), measured on Capy's picker: the
    /// harness rail, the model list, the model card, its height, and the
    /// marks in the rail, the rows and the card.
    pub chooser_rail: f32,
    pub chooser_list: f32,
    pub chooser_height: f32,
    pub chooser_mark: f32,
    pub settings_width: f32,
    pub settings_height: f32,
    pub settings_sidebar: f32,
    /// Greatest width of the Settings form column, its side insets
    /// included: the group cards stay a readable 640 pt and centre in the
    /// sheet however wide the window (the original app's 608 pt column with
    /// cards hanging 14 pt past it).
    pub settings_column: f32,
    /// The project's poster in Settings › Project's header card (16:9).
    pub settings_poster_width: f32,
    pub settings_poster_height: f32,
    /// A Settings row's text field (Name), and its number field with the
    /// unit beside it (Width, Frame Rate).
    pub settings_text_field: f32,
    pub settings_number_field: f32,
    /// Greatest width of the Store's content column (the original app's
    /// 960 pt), centred in its sheet.
    pub store_column: f32,
    pub menu_inset: f32,
    pub menu_row: f32,
    /// Inner radius for a control nested in a control (segment in a segmented control).
    pub inner_radius: f32,
    /// Text tabs and full-height segmented controls in sheets and Settings.
    pub tab: f32,
    /// Pill track of a segmented control or tab strip; its segments are
    /// concentric inside it (`pill_radius − pill_inset`).
    pub pill_radius: f32,
    /// Padding between a pill track and its segments, and between segments.
    pub pill_inset: f32,
    /// Segment and tab corner inside a pill: `pill_radius − pill_inset`.
    pub segment_radius: f32,
    /// Inspector value wells: height inside a `row`, and the least width of
    /// a row's value column (it takes what the label column leaves).
    pub field: f32,
    pub value_column: f32,
    /// The least width of one of Properties' alignment wells: three cells
    /// at the pointer's least target (`3 × hit`). A dock narrower than the
    /// strip wraps a well onto a second line instead of overlapping it.
    pub align_well: f32,
    /// The most a row's value column takes when its panel asks for a cap
    /// (`valueMostToken`): on a wide panel the label and its control stay
    /// together instead of the control stretching to the far edge.
    pub value_column_most: f32,
    /// A timeline property row's values: two wells, each with its mark.
    pub timeline_value_column: f32,
    /// The most a row's label takes before its value; it gives way first
    /// when the panel is too narrow for both.
    pub label_column: f32,
    /// An inspector row: a `field` and the room that parts it from the next.
    pub inspector_row: f32,
    /// Keyframe-toggle diamond and its column.
    pub keyframe: f32,
    /// Timeline geometry.
    pub track_row: f32,
    pub property_row: f32,
    pub ruler: f32,
    /// The viewer's rulers: a band along the top and the leading edge.
    pub viewer_ruler: f32,
    /// A colour wheel's least diameter (Lift, Gamma, Gain, Offset); wheels
    /// grow with the panel's width up to `grade_wheel_max`.
    pub grade_wheel: f32,
    pub grade_wheel_max: f32,
    /// The least width of two colour wheels side by side on their plates
    /// (each wheel and its plate's padding, and the gap between them).
    pub grade_pair: f32,
    /// The most two plates side by side take (each at the largest wheel,
    /// and the gap): past it a row of wheels is centred, never stretched.
    pub grade_pair_max: f32,
    /// A colour wheel's master: the number beside its strip takes most of
    /// six tenths of this.
    pub grade_field: f32,
    /// The curve editor's least graph height; it grows square with the
    /// panel's width up to `curve_editor_max`.
    pub curve_editor: f32,
    /// The curve on its own, before its controls are opened.
    pub curve_strip: f32,
    pub curve_editor_max: f32,
    /// Equal-width columns in each Easing preset family.
    pub easing_preset_columns: f32,
    /// The curve editor's greatest width: a wide panel shows the graph at
    /// 16:9 on the rows' inset, not stretched across it.
    pub curve_editor_wide: f32,
    pub layer_column: f32,
    /// Timeline clip bar corners (v1–3's `chrome.timeline.clipRadius`).
    pub clip_radius: f32,
    pub playhead: f32,
    /// SF Symbol point sizes: toolbar items, panel header buttons, inline row glyphs.
    pub symbol_toolbar: f32,
    pub symbol_panel: f32,
    pub symbol_inline: f32,
    /// Compact chevron in the 24-point status strip.
    #[serde(default = "default_status_workspace_symbol")]
    pub status_workspace_symbol: f32,
    /// A surface's one primary action drawn as a glyph (a composer's Send).
    pub symbol_action: f32,
    /// Minimum pointer target. Smaller glyphs get padded hit areas.
    pub hit: f32,
    pub popover_width: f32,
    /// Electron colour editor geometry; shared by every native colour field.
    pub color_picker_width: f32,
    pub color_picker_plane_width: f32,
    pub color_picker_plane_height: f32,
    pub color_picker_track: f32,
    /// Corner of floating popovers drawn by Powermove (the agent popover).
    pub popover_radius: f32,
    pub sheet_width: f32,
    pub agent_width: f32,
    /// Agent attachment and pop-up geometry, shared by light and dark themes.
    pub agent_attachment: f32,
    pub agent_preview: f32,
    pub agent_attachment_sent: f32,
    /// The Agent popover's height when the window has room (the original
    /// app's 680 pt conversation).
    pub agent_height: f32,
    /// Space between turns in the Agent conversation (`space.xl`).
    pub agent_gap: f32,
    /// Indent per outline level.
    pub tree_indent: f32,
    /// Electron timeline nesting: 12 points per depth, capped at four levels.
    pub timeline_indent: f32,
    /// Layer-kind badge square (timeline, Project list).
    pub kind_badge: f32,
    /// Minimum Project grid thumbnail width.
    pub thumbnail_min: f32,
    /// Content inset inside sheets and Settings panes.
    pub sheet_inset: f32,
    /// Shared value column in sheets.
    pub sheet_value_column: f32,
    /// Width of wide sheets (Export, Expression).
    pub sheet_width_wide: f32,
    /// Tallest a sheet's option body grows before it scrolls, so the sheet
    /// and its footer stay on screen.
    pub sheet_body_max: f32,
    /// Compact two-line export queue rows and their inline progress indicator.
    pub export_job_row: f32,
    pub export_job_progress_width: f32,
    pub export_job_progress_height: f32,
    /// Height of the Export progress sheet's picture of the frame last
    /// encoded: a 16:9 frame across the wide sheet's content.
    pub export_preview: f32,
    pub export_radius: f32,
    pub export_range: f32,
    pub export_progress_footer: f32,
    pub export_footer: f32,
    pub export_action: f32,
    pub export_row: f32,
    pub export_queue: f32,
    pub export_options_height: f32,
    pub export_delivery: f32,
    pub export_options: f32,
    pub export_body: f32,
    pub export_title: f32,
    pub export_header: f32,
    pub export_expanded: f32,
    pub export_height: f32,
    pub export_progress_width: f32,
    pub export_width: f32,
    /// Agent composer grows to this many lines, then scrolls.
    pub composer_max_lines: f32,
    /// The agent composer's corner: concentric with the panel corner it
    /// sits `text_padding` inside (`radius.nested(panel_radius, text_padding)`).
    pub composer_radius: f32,
    /// The same in the Agent popover (`radius.nested(popover_radius, text_padding)`).
    pub composer_popover_radius: f32,
    /// The composer's control row: its height, the "+" button and the Send
    /// circle's diameter.
    pub composer_control: f32,
    /// The composer's "+" glyph square (a thin plus).
    pub composer_add_symbol: f32,
    /// The composer's small glyphs: Send's arrow, Stop's square, the model
    /// chooser's chevron.
    pub composer_symbol: f32,
    /// Settings grouped-form card corner (control_radius + inner_radius).
    pub group_radius: f32,
    /// Minimum Settings row height (row + inset).
    pub form_row: f32,
    /// Space above each Settings section after the first.
    pub section_gap: f32,
    /// Transform handle and path vertex square.
    pub gizmo_handle: f32,
    /// Gizmo stroke and keyline width over the image.
    pub gizmo_keyline: f32,
    /// Rotation handle stem length.
    pub rotation_stem: f32,
    /// How far past a corner handle's grab the pointer turns the box.
    pub rotate_reach: f32,
    /// Anchor point crosshair circle.
    pub anchor_mark: f32,
    /// The transform box's anchor: a tiny ring (its cross reaches two
    /// keylines past it).
    pub transform_anchor: f32,
    /// Opacity of the faint black shadow under the transform box's hairline
    /// and anchor, so the near-white marks read on white footage.
    pub gizmo_halo: f32,
    /// That shadow's blur radius.
    pub gizmo_halo_radius: f32,
    /// Opacity of the transform box's near-white hairline and anchor.
    pub gizmo_frame_opacity: f32,
    /// Opacity of the hover outline's hairline (the layer a click selects).
    pub gizmo_hover_opacity: f32,
    /// Transform handle: a white rounded square.
    pub transform_handle: f32,
    /// The transform handle under the pointer, or held.
    pub transform_handle_hover: f32,
    /// Transform handle corner radius.
    pub transform_handle_radius: f32,
    /// Opacity of the transform handle's black hairline edge.
    pub transform_handle_edge: f32,
    /// Opacity of the transform handle's drop shadow.
    pub transform_handle_shadow: f32,
    /// ...under the pointer, or held.
    pub transform_handle_shadow_hover: f32,
    /// The transform handle shadow's blur radius.
    pub transform_handle_blur: f32,
    /// ...under the pointer, or held.
    pub transform_handle_blur_hover: f32,
    /// How far the transform handle's shadow drops.
    pub transform_handle_drop: f32,
    /// Bézier tangent end circle.
    pub tangent_end: f32,
    /// Transparency checkerboard square.
    pub checker: f32,
    /// Opacity of selected layers drawn outside the frame.
    pub pasteboard_opacity: f32,
    /// Attention dot and drop insertion-line end circle.
    pub status_dot: f32,
    /// Vertical text padding in bubbles, the composer and code blocks.
    pub text_padding: f32,
    /// Drop-target inner stroke (2 under Increase Contrast).
    pub drop_stroke: f32,
    /// Opacity of a drag source left in place.
    pub drag_opacity: f32,
    /// Opacity of `colors.media_badge` fills over media.
    pub media_badge_opacity: f32,
    /// Project media tiles (v1.2.0 `.asset-preview`): the inset of a
    /// tile's badges and actions from its edges, a badge's side padding and
    /// the space between a card's tile and its name.
    pub media_inset: f32,
    /// Height of a tile's duration and status badges.
    pub media_badge_height: f32,
    /// The selection ring inside a tile.
    pub media_ring: f32,
    /// A media kind's glyph centred on a tile without a picture.
    pub media_glyph: f32,
    /// The folder glyph on a folder's tile.
    pub media_folder_glyph: f32,
    /// A Project list row's leading thumbnail (16:9).
    pub media_row_thumb_width: f32,
    pub media_row_thumb_height: f32,
    /// A composition's frame inside its tile (v1.2.0 `.comp-frame`).
    pub media_comp_inset: f32,
    /// Concentric frame and compact thumbnail radii; derived from the tile.
    pub media_frame_radius: f32,
    pub media_small_radius: f32,
    /// Places a composition's open indicator inside the rounded corner.
    pub media_open_dot_inset: f32,
    /// The red (missing) or accent (in cloud) wash over a tile.
    pub media_tint_opacity: f32,
    /// A missing file's remembered picture, dimmed under its badge.
    pub media_offline_opacity: f32,
    /// A picture whose media is still loading.
    pub media_loading_opacity: f32,
    /// The leading room a person's own message leaves free in the Agent
    /// conversation, so it reads as theirs (at most 84 % of the popover's
    /// content).
    pub message_inset: f32,
    /// Mixer channel strip width.
    pub channel_strip: f32,
    /// Mixer fader knob height.
    pub fader_knob: f32,
    /// Space between adjacent rows of any list with hover or selection
    /// (sidebars, the Project panel, Effects, pickers, the panel library):
    /// two highlights never touch.
    pub list_gap: f32,
    /// A source-list row's pitch in Home and utility windows' sidebars.
    pub nav_row: f32,
    /// Welcome window width.
    pub welcome_width: f32,
    /// Welcome window height.
    pub welcome_height: f32,
    /// Width of In and Out brackets on rulers and scrubbers.
    pub mark_bracket: f32,
    /// Linked-clip sync badge height.
    pub sync_badge: f32,
    /// Minimum viewer width for labels in the 3D toolbar.
    pub viewer_3d_labels: f32,
    /// Viewer width below which the 3D toolbar becomes one pull-down.
    pub viewer_3d_collapse: f32,
}
/// The translucent shell: a heavy tint over a behind-window blur, one shared
/// panel material and hairline edges in `text` ink (alphas, 0–1). Reduce
/// Transparency makes the window and panels solid.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Translucency {
    /// Tint over the blur. Darker than `colors.window` in dark, because the
    /// blur lightens the ground: the composite lands near the solid window and
    /// the panel material keeps its step above it (language §3, tonal elevation).
    pub ground: u32,
    pub window: f32,
    pub panel: f32,
    pub edge: f32,
    pub line: f32,
    /// Timeline ruler ticks and the time grid under the tracks, as `text` ink.
    pub tick_minor: f32,
    pub tick_major: f32,
    pub grid: f32,
    /// Media Offline hatch on timeline clips, as `danger` ink.
    pub offline_hatch: f32,
    /// Hover wash under the pointer and soft fills, as `text` ink.
    pub hover: f32,
    /// Neutral on state (selected tab or segment), as `text` ink.
    pub selected: f32,
    /// Pressed wash, as `text` ink.
    pub pressed: f32,
    /// Third text step (`colors.faint`), as `text` ink.
    pub faint: f32,
    /// Tint of the window colour on system glass that carries labels (a
    /// sidebar), so text keeps its contrast over any desktop.
    pub glass_tint: f32,
    /// The floating colour laid under the rows of a palette or menu on
    /// system glass. The glass keeps the rim and shows faintly through; the
    /// rows keep their contrast over any content (a dark viewer in light).
    pub glass_menu: f32,
}
/// A steady tint at the viewer's corners while an agent edits the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AgentGlow {
    /// The hot colour at a corner: the agent's (accent).
    pub color: u32,
    /// The colour its light cools to as it falls off: the accent's deeper
    /// red, at full chroma. Dim orange is brown, dim red-orange still reads
    /// as warm light, so the tail leans red instead of fading the orange.
    pub ember: u32,
    /// Opacity at a corner of the surround.
    pub peak: f32,
    /// How far a corner's glow reaches, as a share of the viewer's shorter side.
    pub reach: f32,
    /// An edit must have run this long (s) before the glow shows.
    pub delay: f64,
    pub fade_in: motion::Spring,
    pub fade_out: motion::Spring,
    /// Leaving for a drag, a scrub or playback.
    pub hide: motion::Spring,
    /// Reduce Motion: a plain cross-fade of this length (s), no drift.
    pub reduced: f64,
    /// Held after the last write (s) while the edit settles.
    pub tail: f64,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Motion {
    pub enter: f64,
    pub bounce: f64,
    pub exit: f64,
    pub reduced: f64,
    pub start_scale: f64,
    /// Hover, press and selection feedback.
    pub interaction: f64,
    /// Pointer rest before the scroll wheel edits a hovered value (s).
    pub wheel_rest: f64,
    /// Still time before the Focus overlay capsule fades (s).
    pub overlay_idle: f64,
    /// Delay before a tooltip appears for hover or keyboard focus (s).
    pub tooltip_delay: f64,
    /// Time window for an immediate tooltip swap to a neighbouring control (s).
    pub tooltip_warm: f64,
    /// How long a status note (`Exported …`) holds before the status line
    /// returns (s); errors stay until replaced.
    pub note_hold: f64,
    /// The command palette's and pop-up menus' fade in and out (s): short,
    /// eased, no spring, so a menu reads as there at once (as Spotlight's
    /// and the system's menus) and never delays typing.
    pub menu_fade: f64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Toolbar,
    FloatingBar,
    Composer,
    Menu,
    Palette,
    Sheet,
    Sidebar,
    Viewer,
    Timeline,
    InspectorRow,
    List,
    Panel,
    /// Transient popovers anchored to a control (colour, easing, zoom).
    Popover,
    /// Small floating controls over the viewer image (zoom, safe areas, 3D view).
    ViewerOverlay,
    /// Agent conversation: dense text, so solid like every work surface.
    AgentPanel,
    StatusBar,
}
impl Surface {
    pub fn permits_glass(self) -> bool {
        matches!(
            self,
            Self::Toolbar
                | Self::FloatingBar
                | Self::Composer
                | Self::Menu
                | Self::Palette
                | Self::Sheet
                | Self::Sidebar
                | Self::Popover
                | Self::ViewerOverlay
        )
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Material {
    Solid,
    Glass,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Tokens {
    pub scheme: Scheme,
    pub accessibility: Accessibility,
    pub colors: Colors,
    pub metrics: Metrics,
    pub space: Space,
    pub radius: Radii,
    pub typography: TypeScale,
    pub motion: Motion,
    pub translucency: Translucency,
    /// Settings, the sign-in sheet and the pickers ([`Settings`]).
    pub settings: Settings,
    /// Text size steps ([`TextSize`]).
    pub text_size: TextSize,
    /// Ink alpha steps ([`Ink`]).
    pub ink: Ink,
    /// The welcome window and the sign-in sheet ([`Welcome`]).
    pub welcome: Welcome,
    #[serde(skip)]
    viewer_patched: bool,
    /// Settings › General › Interface › Split Side Panels Evenly. This Mac's
    /// choice, not a token: never serialized or themed.
    #[serde(skip)]
    pub even_side_panels: bool,
    #[serde(skip)]
    aqua: bool,
    /// The theme's control recipes, resolved for these tokens' scope
    /// ([`look`]). Not a token: never serialized, stock by default.
    #[serde(skip)]
    pub look: look::Look,
}
/// Layer colours, dark then light: the body of a kind badge and the hue a
/// strip takes. Text on them is `text`.
const LABELS: [Labels; 2] = [
    Labels {
        blue: 0x3b4250,
        violet: 0x4a3b6b,
        orange: 0x7a3a1f,
        red: 0x6e2b2b,
        yellow: 0x5c4a17,
        green: 0x24503a,
        teal: 0x1f4b52,
        gray: 0x3a3a3a,
    },
    Labels {
        blue: 0xc9d4e8,
        violet: 0xd8cff0,
        orange: 0xf7cfb6,
        red: 0xf2cac7,
        yellow: 0xefe0b2,
        green: 0xc5e3d1,
        teal: 0xc2e2e3,
        gray: 0xdcdce0,
    },
];
impl Colors {
    /// The colour table of one appearance. Seven roles are chosen in OKLCH: an
    /// ink, four grounds (window, panel, recess, viewer), a floating surface
    /// and the accent. Every other neutral is the ink over a ground at an
    /// alpha step, raised where needed to clear its contrast floor.
    ///
    /// Dark is deep stone, one hue (56°) on every ground at a chroma of 0.005:
    /// mixed hues this deep read as mud. A panel lies one small step above the
    /// window, parted by its hairline more than by its fill.
    /// Light is a cool paper (hue 286°). The accent is Powermove orange; it
    /// marks one action or one state per view and is never a selected fill.
    pub fn of(scheme: Scheme) -> Self {
        let dark = scheme == Scheme::Dark;
        let (ink, window, panel, recess, viewer, floating) = if dark {
            (
                oklch(0.965, 0.002, 56.),
                oklch(0.146, 0.005, 56.),
                oklch(0.186, 0.005, 56.),
                oklch(0.18, 0.005, 56.),
                oklch(0.135, 0.004, 56.),
                oklch(0.238, 0.006, 56.),
            )
        } else {
            (
                oklch(0.201, 0.0124, 270.7),
                oklch(0.95, 0.004, 286.),
                oklch(0.994, 0.0013, 286.),
                oklch(0.971, 0.0027, 286.),
                oklch(0.926, 0.0054, 286.),
                0xffffff,
            )
        };
        // Ink alpha steps: text, secondary, muted; hover and selected fills.
        let (text, secondary, muted, wash, selected, line) = if dark {
            (1., 0.7, 0.54, 0.055, 0.12, 0.12)
        } else {
            (0.96, 0.74, 0.62, 0.045, 0.1, 0.14)
        };
        let field = mix(panel, ink, wash);
        let selected_fill = mix(panel, ink, selected);
        let grounds = [window, panel, field, floating, selected_fill];
        let secondary = color::ink_step(panel, ink, secondary, 4.5, &grounds);
        Self {
            window,
            panel,
            panel_secondary: recess,
            viewer,
            field,
            floating,
            hover: mix(panel, ink, wash + 0.03),
            separator: mix(panel, ink, line),
            text: mix(panel, ink, text),
            secondary,
            muted: color::ink_step(panel, ink, muted, 4.5, &grounds),
            faint: 0,
            raised: 0,
            accent: if dark {
                // A step under v1's #FF6B1A so a white label on it clears 3:1.
                oklch(0.685, 0.2, 42.5)
            } else {
                oklch(0.656, 0.2, 40.5)
            },
            selected_text: 0xffffff,
            selected_fill,
            timeline_selected: mix(panel, if dark { 0xff6b1a } else { 0xf0580a }, 0.18),
            timeline_selected_hover: mix(panel, if dark { 0xff6b1a } else { 0xf0580a }, 0.24),
            fill: 0,
            fill_strong: 0,
            hairline: 0,
            composer_send_idle: 0,
            selected_secondary: secondary,
            selected_danger: if dark { 0xff8a80 } else { 0xa82319 },
            focus: mix(panel, ink, if dark { 0.58 } else { 0.5 }),
            accent_text: if dark {
                oklch(0.753, 0.16, 47.)
            } else {
                oklch(0.527, 0.1735, 37.8)
            },
            accent_wash: mix(
                panel,
                if dark { 0xff6b1a } else { 0xf0580a },
                if dark { 0.16 } else { 0.1 },
            ),
            verified: if dark { 0x0a84ff } else { 0x007aff },
            danger: if dark {
                oklch(0.68, 0.18, 27.6)
            } else {
                oklch(0.532, 0.19, 29.3)
            },
            warning: if dark {
                oklch(0.769, 0.165, 70.)
            } else {
                oklch(0.542, 0.124, 62.5)
            },
            success: if dark {
                oklch(0.763, 0.154, 159.)
            } else {
                oklch(0.514, 0.11, 161.)
            },
            media_badge: 0x000000,
            // Over a light surround a lighter cyan fades; a deeper one
            // still reads over a dark picture.
            viewer_guide: if dark {
                oklch(0.78, 0.13, 215.)
            } else {
                oklch(0.62, 0.13, 220.)
            },
            viewer_grid: 0xd8d8d8,
            scope_red: 0xff6b62,
            scope_green: 0x4fd58a,
            scope_blue: 0x6ba6ff,
            channel_red: if dark {
                oklch(0.72, 0.15, 25.)
            } else {
                oklch(0.53, 0.17, 27.)
            },
            channel_green: if dark {
                oklch(0.78, 0.14, 150.)
            } else {
                oklch(0.52, 0.13, 150.)
            },
            channel_blue: if dark {
                oklch(0.74, 0.13, 255.)
            } else {
                oklch(0.52, 0.16, 262.)
            },
            labels: LABELS[usize::from(!dark)],
            welcome_ground: 0x131212,
            welcome_field_light: 0xff7a2e,
            welcome_field_deep: 0xa3301a,
            brand_claude: 0xd97757,
            white: 0xffffff,
            export_ink: 0x25150b,
            export_success: 0x59c993,
            export_action: 0xff701f,
            black: 0x000000,
        }
    }
}
pub const TEXT_FONT: &str = ".SystemUIFont";
pub const MONO_FONT: &str = "SF Mono";
/// The installed monospaced face for rendered code and version labels.
/// AppKit text editors use this as the fallback for SF Mono.
pub const CODE_FONT: &str = "Menlo";

/// A theme patch named a field pm-design does not have, or gave it an unusable value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchError(pub String);

macro_rules! patchable {
    ($($($seg:ident).+ : $kind:ident),* $(,)?) => {
        /// Every field a theme may patch, as `group.field` (or `group.sub.field`). The JS
        /// theme pipeline's `native` targets must be a subset of this list (see `tests/spec.rs`).
        pub const PATCHABLE: &[&str] = &[$(patchable!(@key $($seg).+)),*];
        /// Current value of a patchable field (`"metrics.gap"` → 6), as the theme
        /// pipeline's `environment.nativeTokens` expects. `None` for other names.
        pub fn field(&self, name: &str) -> Option<f64> {
            match Self::canonical_token_name(name) {
                $(patchable!(@key $($seg).+) => Some(patchable!(@get self, $($seg).+) as f64),)*
                _ => None,
            }
        }
        fn set_field(&mut self, name: &str, value: f64) -> Result<(), PatchError> {
            if name == "colors.clip" {
                patchable!(@assign self.colors.labels.blue, color, value, name)?;
                self.colors.labels.gray = self.colors.labels.blue;
                return Ok(());
            }
            match Self::canonical_token_name(name) {
                $(patchable!(@key $($seg).+) => {
                    patchable!(@set self, $($seg).+, $kind, value, name)
                })*
                _ => Err(Self::unknown_token(name)),
            }
        }
    };
    (@key $a:ident . $b:ident) => {
        concat!(stringify!($a), ".", stringify!($b))
    };
    (@key $a:ident . $b:ident . $c:ident) => {
        concat!(stringify!($a), ".", stringify!($b), ".", stringify!($c))
    };
    (@get $this:ident, $a:ident . $b:ident) => {
        $this.$a.$b
    };
    (@get $this:ident, $a:ident . $b:ident . $c:ident) => {
        $this.$a.$b.$c
    };
    (@set $this:ident, $a:ident . $b:ident, $kind:ident, $value:ident, $name:ident) => {
        patchable!(@assign $this.$a.$b, $kind, $value, $name)
    };
    (@set $this:ident, $a:ident . $b:ident . $c:ident, $kind:ident, $value:ident, $name:ident) => {
        patchable!(@assign $this.$a.$b.$c, $kind, $value, $name)
    };
    (@assign $target:expr, color, $value:ident, $name:ident) => {{
        if !((0. ..=16_777_215.).contains(&$value) && $value.fract() == 0.) {
            return Err(PatchError(format!("{} needs an opaque 0xRRGGBB colour", $name)));
        }
        $target = $value as u32;
        Ok(())
    }};
    (@assign $target:expr, size, $value:ident, $name:ident) => {{
        if !($value.is_finite() && $value >= 0.) {
            return Err(PatchError(format!("{} needs a finite, non-negative size", $name)));
        }
        $target = $value as f32;
        Ok(())
    }};
    (@assign $target:expr, alpha, $value:ident, $name:ident) => {{
        if !($value.is_finite() && (0. ..=1.).contains(&$value)) {
            return Err(PatchError(format!("{} needs a finite opacity in 0..=1", $name)));
        }
        $target = $value as f32;
        Ok(())
    }};
}
impl Tokens {
    /// The ground around the composition in the viewer: the panel tint over
    /// the window ground, as the viewer's own header bar shows it, so the
    /// canvas sits inside its panel instead of in a darker hole.
    pub fn viewer_surround(&self) -> u32 {
        if self.viewer_patched || self.colors.viewer != Colors::of(self.scheme).viewer {
            self.colors.viewer
        } else {
            color::mix(
                self.colors.window,
                self.colors.panel,
                self.translucency.panel,
            )
        }
    }
    /// The glow around the viewer's picture while an agent edits it.
    pub fn agent_glow(&self) -> AgentGlow {
        let dark = self.scheme == Scheme::Dark;
        AgentGlow {
            color: self.colors.accent,
            ember: if dark {
                oklch(0.6, 0.22, 27.)
            } else {
                oklch(0.6, 0.21, 30.)
            },
            // Laid over the surround at full chroma, close to the corners:
            // a screen blend, a whitened core or a reach along the edges
            // turns the orange to a brown frame.
            peak: if dark { 0.25 } else { 0.12 },
            reach: 0.2,
            delay: 0.15,
            fade_in: motion::Spring::settling(self.motion.interaction),
            fade_out: motion::Spring::settling(self.motion.exit),
            hide: motion::Spring::settling(self.motion.exit),
            reduced: self.motion.reduced,
            tail: 0.3,
        }
    }
    /// Header, the idle composer (one line of draft over its row of
    /// controls, inside its edge and padding) and the bottom inset.
    /// The Agent panel's header, its thread row and its idle composer: the edge, one line
    /// of draft (v1's 1.5 leading, 7 pt inset above and below: the shell's
    /// composer text origin), `space.xl`, the control row and `space.md`
    /// under it, the composer `text_padding` off the panel's bottom.
    pub fn agent_panel_minimum_height(&self) -> f32 {
        let m = &self.metrics;
        let draft = (self.typography.body * 1.5 + 2. * 7.).max(m.hit);
        m.header + m.control + m.text_padding + 2. * m.border + draft + self.space.xl + m.hit + self.space.md
    }

    /// The editing workspace: its own warm neutrals and materials, denser than
    /// the app's sheets and windows ([`Tokens::new`]). A panel lies one small
    /// step above the window, parted by its hairline and no shadow. Defaults
    /// come before theme overrides and accessibility floors.
    pub fn editor(scheme: Scheme, accessibility: Accessibility) -> Self {
        let mut t = Self::new(scheme, accessibility);
        if scheme == Scheme::Dark {
            let c = &mut t.colors;
            c.window = 0x0e0d0c;
            c.panel_secondary = 0x14110f;
            c.viewer = c.panel;
            c.field = 0x211f1e;
            c.floating = 0x211f1e;
            c.text = 0xf3f2f1;
            c.secondary = 0xaaa7a5;
            c.muted = 0xa39f9d;
            c.selected_secondary = c.secondary;
            c.accent_text = 0xff8b4c;
            c.separator = 0x2a2726;
            c.selected_fill = 0x2f2d2c;
            c.hover = 0x272524;
            c.timeline_selected = c.selected_fill;
            c.timeline_selected_hover = 0x393736;
            t.translucency.ground = c.window;
            t.translucency.hover = 0.09;
        } else {
            let c = &mut t.colors;
            c.panel_secondary = 0xf6f6f8;
            c.viewer = c.panel;
            c.field = 0xededf0;
            c.floating = c.panel;
            c.text = 0x252525;
            c.secondary = 0x57565a;
            c.muted = 0x64605d;
            c.accent_text = 0xbe490b;
            c.separator = 0xdcdce0;
            c.hover = 0xeeeef1;
            c.selected_fill = 0xd2dff0;
            c.timeline_selected = c.selected_fill;
            c.timeline_selected_hover = 0xc6d6eb;
        }
        t.aqua = true;
        t.typography.semibold_weight = 600.;
        t.typography.timecode = 12.;
        let m = &mut t.metrics;
        m.dock_gap = 8.;
        m.panel_radius = 12.;
        m.status = 23.;
        m.group_radius = 9.;
        m.comp_tab_height = m.hit;
        m.comp_tab_leading = 9.;
        m.comp_tab_trailing = 9.;
        m.comp_tab_gap = t.space.sm;
        m.layer_column = 380.;
        m.track_row = 28.;
        m.property_row = m.track_row;
        // The ruler's band is a header like every other panel's.
        m.ruler = m.header;
        m.media_row_thumb_width = 40.;
        m.media_row_thumb_height = m.field;
        t.enforce_accessibility();
        t.derive_fills();
        t.derive_composer_radii();
        t
    }

    /// A form group's card.
    pub fn form_card(&self) -> u32 {
        match (self.aqua(), self.scheme) {
            (true, Scheme::Dark) => self.colors.field,
            (true, Scheme::Light) => 0xffffff,
            _ => self.colors.fill,
        }
    }

    /// The editor's dark appearance.
    pub fn carbon(&self) -> bool {
        self.scheme == Scheme::Dark && self.aqua()
    }

    /// The editor's own materials. Increase Contrast draws the plain ones.
    pub fn aqua(&self) -> bool {
        self.aqua && !self.accessibility.increase_contrast
    }

    pub fn new(scheme: Scheme, accessibility: Accessibility) -> Self {
        let colors = Colors::of(scheme);
        let ground = colors.window;
        let space = Space {
            hair: 2.,
            xs: 4.,
            sm: 6.,
            md: 8.,
            lg: 12.,
            xl: 16.,
            xxl: 24.,
            section: 32.,
        };
        let radius = Radii::new(4.);
        let mut tokens = Self {
            scheme,
            accessibility,
            colors,
            space,
            radius,
            metrics: Metrics {
                gap: space.sm,
                inset: space.lg,
                panel_radius: radius.lg,
                control_radius: radius.md,
                capsule_radius: 17.,
                header: 38.,
                row: 28.,
                status: 24.,
                toolbar: 52.,
                titlebar: 28.,
                toolbar_title_width: 160.,
                toolbar_title_line: 14.,
                control: 28.,
                comp_tab_height: 22.,
                comp_tab_leading: 10.,
                comp_tab_trailing: 6.,
                comp_tab_close: 16.,
                comp_tab_gap: 2.,
                comp_tab_content_gap: 4.,
                dock_gap: space.md,
                sidebar: 224.,
                border: 1.,
                min_panel: 72.,
                splitter_reach: 4.,
                min_center: 180.,
                keyboard_step: 10.,
                drag_threshold: 3.,
                panel_drag_threshold: 5.,
                panel_least: 88.,
                column_least: 200.,
                column_most: 760.,
                percent_field: 48.,
                band_least: 120.,
                band_room: 160.,
                edge_strip: 96.,
                edge_strip_bottom: 56.,
                dock_reach: 28.,
                splitter_dead_zone: 2.,
                splitter_glow: 180.,
                splitter_glow_width: 4.,
                window_width: 1440.,
                window_height: 900.,
                min_width: 980.,
                min_height: 640.,
                palette_width: 520.,
                palette_height: 360.,
                field_menu_width: 300.,
                field_menu_height: 280.,
                chooser_rail: 36.,
                chooser_list: 320.,
                chooser_height: 360.,
                chooser_mark: 16.,
                settings_width: 760.,
                settings_height: 520.,
                settings_sidebar: 200.,
                settings_column: 680.,
                settings_poster_width: 96.,
                settings_poster_height: 54.,
                settings_text_field: 220.,
                settings_number_field: 96.,
                store_column: 960.,
                menu_inset: 12.,
                menu_row: 30.,
                inner_radius: radius.nested(radius.lg, space.sm),
                tab: 28.,
                pill_radius: radius.md,
                pill_inset: space.hair,
                segment_radius: radius.nested(radius.md, space.hair),
                field: 24.,
                inspector_row: 32.,
                value_column: 128.,
                align_well: 72.,
                value_column_most: 240.,
                timeline_value_column: 152.,
                label_column: 120.,
                keyframe: 9.,
                // v1's row height: the strip is 26 pt, tall enough for its
                // material to read, with no density lost against v1.
                track_row: 30.,
                property_row: 28.,
                ruler: 24.,
                viewer_ruler: 16.,
                grade_wheel: 112.,
                grade_wheel_max: 220.,
                grade_pair: 2. * (112. + 2. * space.sm) + space.sm,
                grade_pair_max: 2. * 220. + space.sm,
                grade_field: 72.,
                curve_editor: 200.,
                curve_strip: 83.,
                curve_editor_max: 360.,
                easing_preset_columns: 3.,
                curve_editor_wide: 640.,
                layer_column: 368.,
                clip_radius: radius.sm,
                playhead: 1.,
                symbol_toolbar: 14.,
                symbol_panel: 14.,
                symbol_inline: 12.,
                status_workspace_symbol: default_status_workspace_symbol(),
                symbol_action: 20.,
                hit: 24.,
                popover_width: 260.,
                color_picker_width: 520.,
                color_picker_plane_width: 224.,
                color_picker_plane_height: 208.,
                color_picker_track: 14.,
                popover_radius: radius.xl,
                sheet_width: 480.,
                // The original app's popover: room for a reply beside a
                // tool group's mono chips without wrapping every line.
                agent_width: 440.,
                agent_attachment: 56.,
                agent_preview: 72.,
                agent_attachment_sent: 40.,
                agent_height: 680.,
                agent_gap: space.xl,
                tree_indent: 16.,
                timeline_indent: 12.,
                kind_badge: 18.,
                thumbnail_min: 120.,
                sheet_inset: 20.,
                sheet_value_column: 240.,
                sheet_width_wide: 600.,
                sheet_body_max: 440.,
                export_job_row: 44.,
                export_job_progress_width: 80.,
                export_job_progress_height: 2.,
                export_preview: 252.,
                export_radius: 10.,
                export_range: 22.,
                export_progress_footer: 72.,
                export_footer: 76.,
                export_action: 36.,
                export_row: 34.,
                export_queue: 214.,
                export_options_height: 338.,
                export_delivery: 368.,
                export_options: 360.,
                export_body: 396.,
                export_title: 60.,
                export_header: 64.,
                export_expanded: 748.,
                export_height: 536.,
                export_progress_width: 496.,
                export_width: 808.,
                composer_max_lines: 10.,
                // Derived with the panel corners (`derive_composer_radii`).
                composer_radius: 0.,
                composer_popover_radius: 0.,
                composer_control: 22.,
                composer_add_symbol: 16.,
                composer_symbol: 15.,
                group_radius: radius.lg,
                form_row: 40.,
                section_gap: 40.,
                gizmo_handle: 7.,
                gizmo_keyline: 1.,
                rotation_stem: 18.,
                rotate_reach: 14.,
                anchor_mark: 11.,
                transform_anchor: 5.,
                gizmo_halo: if accessibility.increase_contrast {
                    0.7
                } else {
                    0.45
                },
                gizmo_halo_radius: 1.,
                gizmo_frame_opacity: if accessibility.increase_contrast {
                    1.
                } else {
                    0.88
                },
                gizmo_hover_opacity: if accessibility.increase_contrast {
                    0.7
                } else {
                    0.5
                },
                transform_handle: 6.,
                transform_handle_hover: 7.5,
                transform_handle_radius: 1.25,
                transform_handle_edge: if accessibility.increase_contrast {
                    0.45
                } else {
                    0.2
                },
                transform_handle_shadow: 0.32,
                transform_handle_shadow_hover: 0.5,
                transform_handle_blur: 1.5,
                transform_handle_blur_hover: 2.5,
                transform_handle_drop: 0.5,
                tangent_end: 6.,
                checker: 8.,
                pasteboard_opacity: 0.35,
                status_dot: 6.,
                text_padding: 8.,
                drop_stroke: if accessibility.increase_contrast {
                    2.
                } else {
                    1.5
                },
                drag_opacity: 0.5,
                media_badge_opacity: 0.55,
                media_inset: space.xs,
                media_badge_height: 16.,
                media_ring: 2.,
                media_glyph: 22.,
                media_folder_glyph: 30.,
                media_row_thumb_width: 32.,
                media_row_thumb_height: 18.,
                media_comp_inset: space.md,
                media_frame_radius: 0.,
                media_small_radius: 0.,
                media_open_dot_inset: 0.,
                media_tint_opacity: 0.1,
                media_offline_opacity: 0.32,
                media_loading_opacity: 0.55,
                message_inset: 52.,
                channel_strip: 72.,
                fader_knob: 14.,
                list_gap: 2.,
                nav_row: 32.,
                welcome_width: 900.,
                welcome_height: 640.,
                mark_bracket: 6.,
                sync_badge: 16.,
                viewer_3d_labels: 860.,
                viewer_3d_collapse: 560.,
            },
            typography: TypeScale {
                minimum: 11.,
                body: 12.,
                label: 12.,
                title: 13.,
                display: 24.,
                reading: 13.,
                heading: 15.,
                timecode: 13.,
                regular_weight: 400.,
                medium_weight: 500.,
                semibold_weight: 500.,
                display_weight: 600.,
                export_label: 14.,
                export_name: 18.,
                export_title: 21.,
                dense_leading: 1.3,
                reading_leading: 1.45,
                text_optical_size: 12.,
                display_optical_size: 24.,
                heading_tracking: -0.1,
                display_tracking: -0.2,
            },
            motion: Motion {
                enter: 0.32,
                bounce: 0.15,
                exit: 0.12,
                reduced: 0.15,
                start_scale: 0.96,
                interaction: 0.075,
                wheel_rest: 0.5,
                overlay_idle: 2.,
                tooltip_delay: 0.38,
                tooltip_warm: 0.6,
                note_hold: 2.2,
                menu_fade: 0.1,
            },
            settings: Settings::of(scheme),
            text_size: TextSize::new(),
            ink: Ink::new(),
            welcome: Welcome::new(),
            look: Default::default(),
            translucency: {
                // Two surface tones per appearance. Chrome (the title bar
                // band, the sidebar's glass and the ground around the
                // content) is one heavy tint of the window colour over the
                // behind-window blur, the same alpha on the blur and on the
                // glass so they land on one tone; content (Home's sheet,
                // panels, the viewer's surround) is the panel colour, solid
                // as a Mac's content areas: a translucent panel picked up the
                // desktop, a second content tone beside Home's solid sheet.
                // Reduce Transparency makes the chrome solid too.
                let solid = accessibility.reduce_transparency;
                match scheme {
                    Scheme::Dark => Translucency {
                        ground,
                        // Less of the desktop than in light: at 0.9 a bright wallpaper
                        // lifted the window onto the panel's own tone.
                        window: if solid { 1. } else { 0.95 },
                        panel: 1.,
                        edge: 0.08,
                        line: 0.08,
                        tick_minor: 0.14,
                        tick_major: 0.3,
                        grid: 0.04,
                        offline_hatch: 0.28,
                        hover: 0.06,
                        selected: 0.1,
                        pressed: 0.14,
                        faint: 0.36,
                        glass_tint: 0.95,
                        glass_menu: 0.72,
                    },
                    Scheme::Light => Translucency {
                        ground,
                        window: if solid { 1. } else { 0.9 },
                        panel: 1.,
                        edge: 0.08,
                        line: 0.08,
                        tick_minor: 0.14,
                        tick_major: 0.3,
                        grid: 0.04,
                        offline_hatch: 0.28,
                        hover: 0.045,
                        selected: 0.07,
                        pressed: 0.1,
                        faint: 0.42,
                        glass_tint: 0.9,
                        glass_menu: 0.84,
                    },
                }
            },
            viewer_patched: false,
            even_side_panels: false,
            aqua: false,
        };
        tokens.enforce_accessibility();
        tokens.derive_fills();
        tokens.derive_media_geometry();
        tokens.derive_composer_radii();
        tokens
    }
    /// The composer sits `text_padding` inside its panel's bottom corners.
    fn derive_composer_radii(&mut self) {
        let (r, m) = (self.radius, &mut self.metrics);
        m.composer_radius = r.nested(m.panel_radius, m.text_padding);
        m.composer_popover_radius = r.nested(m.popover_radius, m.text_padding);
    }
    fn derive_media_geometry(&mut self) {
        let m = &mut self.metrics;
        m.media_frame_radius = (m.control_radius - m.media_comp_inset).max(2.);
        m.media_small_radius = (m.control_radius - m.media_inset).max(2.);
        m.media_open_dot_inset =
            m.media_comp_inset + m.media_frame_radius * (1. - 1. / 2_f32.sqrt()) + 3.;
    }
    /// Everything that is `text` ink over a ground at an alpha step follows a
    /// theme's colour patch: soft fills, the raised surface, hairlines and the
    /// third text step.
    fn derive_fills(&mut self) {
        let (ink, ground, t) = (self.colors.text, self.colors.panel, self.translucency);
        let c = &mut self.colors;
        c.fill = mix(ground, ink, t.hover);
        // The on state sits on raised tracks as well as panels.
        c.fill_strong = mix(c.floating, ink, t.selected);
        c.raised = match self.scheme {
            Scheme::Dark => mix(c.floating, ink, 0.07),
            Scheme::Light => c.floating,
        };
        c.faint = mix(ground, ink, t.faint);
        c.composer_send_idle = mix(c.floating, ink, t.hover / 2.);
        c.hairline = if self.accessibility.increase_contrast {
            c.separator
        } else {
            mix(ground, ink, t.edge)
        };
    }
    /// Increase Contrast always wins, including over a theme patch: text steps
    /// rise to 7:1 and 4.5:1 on every ground, separators to 3:1, strokes double.
    fn enforce_accessibility(&mut self) {
        if !self.accessibility.increase_contrast {
            return;
        }
        let c = &mut self.colors;
        let grounds = [c.window, c.panel, c.field, c.floating, c.selected_fill];
        c.separator = color::ink_step(c.panel, c.text, 0.46, 3., &[c.panel, c.window]);
        c.secondary = color::ink_step(c.panel, c.text, 0.86, 7., &grounds);
        c.selected_secondary = c.secondary;
        c.muted = color::ink_step(c.panel, c.text, 0.74, 4.5, &grounds);
        c.focus = mix(c.panel, c.text, 0.88);
        c.accent_text = match self.scheme {
            Scheme::Dark => 0xffa073,
            Scheme::Light => 0x9a2f00,
        };
        self.metrics.border = 2.;
        self.metrics.drop_stroke = 2.;
        // Washes and on states read at a glance under Increase Contrast.
        let t = &mut self.translucency;
        (t.hover, t.selected, t.pressed) = match self.scheme {
            Scheme::Dark => (0.1, 0.16, 0.2),
            Scheme::Light => (0.08, 0.12, 0.16),
        };
    }
    /// Resolves friendly clip-colour aliases to their canonical patchable token name.
    pub fn canonical_token_name(name: &str) -> &str {
        match name {
            "colors.clip_video" | "colors.clipVideo" => "colors.labels.teal",
            "colors.clip_audio" | "colors.clipAudio" => "colors.labels.green",
            "colors.clip" | "colors.clip_text" | "colors.clipText" | "colors.clip_title" => "colors.labels.blue",
            other => other,
        }
    }
    /// Expands a friendly clip-colour alias into every canonical patchable token it targets.
    pub fn resolve_token_targets(name: &str) -> &'static [&'static str] {
        match name {
            "colors.clip" => &["colors.labels.blue", "colors.labels.gray"],
            "colors.clip_video" | "colors.clipVideo" => &["colors.labels.teal"],
            "colors.clip_audio" | "colors.clipAudio" => &["colors.labels.green"],
            "colors.clip_text" | "colors.clipText" | "colors.clip_title" => {
                &["colors.labels.blue"]
            }
            _ => &[],
        }
    }
    patchable! {
        colors.window: color, colors.panel: color, colors.panel_secondary: color,
        colors.viewer: color, colors.field: color, colors.floating: color,
        colors.hover: color, colors.separator: color, colors.text: color,
        colors.secondary: color, colors.muted: color, colors.accent: color,
        colors.timeline_selected: color, colors.timeline_selected_hover: color,
        colors.selected_text: color, colors.selected_fill: color, colors.focus: color,
        colors.accent_text: color, colors.accent_wash: color, colors.verified: color,
        colors.danger: color,
        colors.warning: color, colors.success: color,
        colors.labels.blue: color, colors.labels.violet: color, colors.labels.orange: color,
        colors.labels.red: color, colors.labels.yellow: color, colors.labels.green: color,
        colors.labels.teal: color, colors.labels.gray: color,
        metrics.gap: size, metrics.inset: size, metrics.panel_radius: size,
        metrics.control_radius: size, metrics.inner_radius: size, metrics.header: size,
        metrics.tab: size, metrics.pill_radius: size, metrics.pill_inset: size,
        metrics.segment_radius: size,
        metrics.agent_attachment: size, metrics.agent_preview: size, metrics.agent_attachment_sent: size,
        metrics.row: size, metrics.control: size, metrics.field: size,
        metrics.timeline_value_column: size, metrics.value_column: size, metrics.border: size, metrics.track_row: size,
        metrics.layer_column: size, metrics.keyframe: size, metrics.toolbar: size,
        metrics.sidebar: size,
        radius.base: size, radius.xs: size, radius.sm: size,
        radius.md: size, radius.lg: size, radius.xl: size,
        space.hair: size, space.xs: size, space.sm: size, space.md: size,
        space.lg: size, space.xl: size, space.xxl: size, space.section: size,
        typography.minimum: size, typography.body: size, typography.label: size,
        typography.title: size, typography.reading: size, typography.heading: size,
        typography.display: size,
        colors.media_badge: color,
        metrics.timeline_indent: size,
        metrics.kind_badge: size,
        metrics.thumbnail_min: size,
        metrics.status_dot: size,
        translucency.window: alpha,
        translucency.panel: alpha,
        translucency.hover: alpha,
        translucency.selected: alpha,
        translucency.pressed: alpha,
        translucency.edge: alpha,
        translucency.faint: alpha,
        metrics.dock_gap: size,
        metrics.status: size,
        metrics.ruler: size,
        metrics.playhead: size,
        metrics.clip_radius: size,
        colors.viewer_guide: color,
        colors.viewer_grid: color,
    }
    /// Apply a translated theme's `nativePatch` (field name → number). Fields are
    /// applied in order; accessibility overrides are re-applied afterwards, so a
    /// theme can never lower contrast below the Increase Contrast floor.
    pub fn apply_patch<'a>(
        &mut self,
        patch: impl IntoIterator<Item = (&'a str, f64)>,
    ) -> Result<(), PatchError> {
        let mut next = self.clone();
        let mut has_dock_gap = false;
        for (name, value) in patch {
            next.set_field(name, value)?;
            if name == "metrics.dock_gap" {
                has_dock_gap = true;
            }
            // v1 themes have one gap (`--gap`): it spaces the docks too.
            if name == "metrics.gap" && !has_dock_gap {
                next.metrics.dock_gap = next.metrics.gap;
            }
            if name == "colors.window" {
                next.translucency.ground = next.colors.window;
            }
            if name == "colors.viewer" {
                next.viewer_patched = true;
            }
        }
        next.enforce_accessibility();
        next.derive_fills();
        next.derive_media_geometry();
        next.derive_composer_radii();
        *self = next;
        Ok(())
    }
    /// The veil over the timeline's tracks outside the work area, as
    /// (colour, alpha): the canvas's second step, so strips there fade
    /// toward the ground in either appearance. Names are painted over it.
    pub fn work_area_veil(&self) -> (u32, f32) {
        // The editor's ruler brackets already say where the work area ends.
        (self.colors.panel_secondary, if self.aqua() { 0.12 } else { 0.3 })
    }
    /// Divider under a panel header, between list columns and above the status line.
    pub fn line(&self) -> (u32, f32) {
        if self.accessibility.increase_contrast {
            (self.colors.separator, 1.)
        } else {
            (self.colors.text, self.translucency.line)
        }
    }
    /// Window ground as (colour, alpha): the `ground` tint over the blur, or
    /// the solid `window` colour under Reduce Transparency.
    pub fn ground(&self) -> (u32, f32) {
        if self.translucent() {
            (self.translucency.ground, self.translucency.window)
        } else {
            (self.colors.window, 1.)
        }
    }
    /// The window ground needs a behind-window blur under it.
    pub fn translucent(&self) -> bool {
        self.translucency.window < 1.
    }
    /// The spring for `preset` under the current accessibility settings:
    /// Reduce Motion snaps anything that moves or scales and turns fades into
    /// the `motion.reduced` cross-fade.
    pub fn spring(&self, preset: motion::Preset) -> motion::Spring {
        if !self.accessibility.reduce_motion {
            preset.spring(&self.motion)
        } else if preset.moves() {
            motion::Spring::SNAP
        } else {
            motion::Spring::settling(self.motion.reduced)
        }
    }
    pub fn material(&self, surface: Surface) -> Material {
        if !surface.permits_glass() || self.accessibility.reduce_transparency {
            Material::Solid
        } else {
            Material::Glass
        }
    }
}
/// Persisted dimensions are workspace data, not styling literals in views.
pub mod workspace {
    pub const DEFAULT_LEFT: f32 = 300.;
    pub const DEFAULT_RIGHT: f32 = 300.;
    pub const DEFAULT_TIMELINE: f32 = 344.;
    pub const DEFAULT_EFFECTS: f32 = 268.;
    /// The Agent, pinned under Effects in the Default workspace.
    pub const DEFAULT_AGENT: f32 = 280.;
}

/// One tab, wherever a strip of them shows: the window's project tabs
/// (AppKit, in the toolbar) and a panel stack's tabs (GPUI, in its header)
/// are the same tab. A quiet title; the showing tab a soft neutral pill;
/// the tab under the pointer a wash of that pill; a closable tab's close
/// button slides in at its trailing end on hover while the title's end
/// fades out under it, so the title never moves. Height `metrics.control`.
pub mod tab {
    use super::Scheme;
    /// A title stands this far inside each end of its tab.
    pub const PAD: f32 = 14.;
    /// Between neighbouring tabs.
    pub const GAP: f32 = 4.;
    /// The pill's alpha of [`ink`]: the showing tab, and the one under the
    /// pointer at the end of its wash.
    pub const FILL: f32 = 0.08;
    /// The wash under the pointer on a tab that is not showing: about half
    /// the showing tab's pill, so a hovered tab never reads as selected.
    pub const FILL_HOVER: f32 = FILL * 0.5;
    /// The pill in a window that is not the main one.
    pub const FILL_INACTIVE: f32 = FILL * 0.6;
    /// A tab carried along its strip by the pointer.
    pub const FILL_LIFTED: f32 = FILL * 1.75;
    /// The close button's side and gap to the trailing end.
    pub const CLOSE: f32 = 16.;
    pub const CLOSE_PAD: f32 = 8.;
    /// How much of the title fades out before the close button.
    pub const FADE: f32 = 14.;
    /// Narrowest a long title's tab gets: enough of a name to tell tabs apart.
    pub const MIN: f32 = 96.;
    /// Widest a tab grows; a longer title truncates.
    pub const MAX: f32 = 180.;
    /// The pill's one neutral ink: black on light, white on dark.
    pub fn ink(scheme: Scheme) -> u32 {
        match scheme {
            Scheme::Light => 0x000000,
            Scheme::Dark => 0xffffff,
        }
    }
}

/// The desktop dock's CSS mask uses a 28 point linear ramp.
pub const DOCK_SCROLL_FADE: f32 = 28.;

