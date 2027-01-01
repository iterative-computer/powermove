//! Keeps pm-design, the design spec and the theme pipeline in step.
//!
//! - `docs/native/design/tokens.md` carries a generated table between markers.
//!   It must equal what these tokens produce. Regenerate with
//!   `PM_UPDATE_DESIGN_SNAPSHOT=1 cargo test -p pm-design`.
//! - Every token needs a role sentence below; a new field without one fails.
//! - The contrast and material rules in `language.md` are asserted here.
//! - The JS theme pipeline may only target fields that `Tokens::PATCHABLE` lists.
use pm_design::*;
use serde_json::Value;
use std::path::PathBuf;

const ROLES: &[(&str, &str)] = &[
    ("colors.export_ink", "Export: label on the primary action"),
    ("colors.export_success", "Export: completed progress and Done"),
    ("colors.export_action", "Export: primary action and progress"),
    ("typography.export_label", "Export: labels and values"),
    ("typography.export_name", "Export: file name and progress heading"),
    ("typography.export_title", "Export: settings heading"),
    ("metrics.export_radius", "Export: preview and action corners"),
    ("metrics.export_range", "Export: range band"),
    ("metrics.export_progress_footer", "Export: progress footer"),
    ("metrics.export_footer", "Export: settings footer"),
    ("metrics.export_action", "Export: action button height"),
    ("metrics.export_row", "Export: field row"),
    ("metrics.export_queue", "Export: expanded queue list height"),
    ("metrics.export_options_height", "Export: options before scrolling"),
    ("metrics.export_delivery", "Export: destination column width"),
    ("metrics.export_options", "Export: settings column width"),
    ("metrics.export_body", "Export: settings columns height"),
    ("metrics.export_title", "Export: progress header and destination row"),
    ("metrics.export_header", "Export: settings header"),
    ("metrics.export_expanded", "Export: progress with queue expanded"),
    ("metrics.export_height", "Export: settings sheet height"),
    ("metrics.export_progress_width", "Export: progress sheet width"),
    ("metrics.export_width", "Export: settings sheet width"),
    ("colors.welcome_ground", "Welcome stage: the ground left of the window"),
    ("colors.welcome_field_light", "Welcome stage: the orange field, light end"),
    ("colors.welcome_field_deep", "Welcome stage: the orange field, deep end"),
    ("colors.brand_claude", "Anthropic's mark colour for the Claude Code mark"),
    ("colors.white", "Pure white: marks over the welcome field"),
    ("colors.black", "Pure black: veils, a clear window's backing"),
    ("metrics.list_gap", "Space between adjacent hoverable or selectable list rows: highlights never touch"),
    ("metrics.nav_row", "A source-list row's pitch in Home and utility sidebars"),
    ("settings.window_width", "Settings window width (fixed)"),
    ("settings.window_height", "Settings window least height"),
    ("settings.window_default_height", "Settings window first height"),
    ("settings.sidebar", "Settings sidebar width"),
    ("settings.sidebar_row", "Settings sidebar row highlight height"),
    ("settings.sidebar_tile", "Settings sidebar section tile side"),
    ("settings.tile_radius", "A section tile's corner"),
    ("settings.sidebar_inset", "Sidebar highlight's side inset"),
    ("settings.account_row", "Settings account row height"),
    ("settings.avatar", "Settings account avatar side"),
    ("settings.header_height", "Settings page header band and sidebar group header row"),
    ("settings.header_tile", "Settings page header's tile side"),
    ("settings.page_inset", "Settings page side inset"),
    ("settings.page_top", "Air above the first Settings card"),
    ("settings.page_bottom", "Air under the last Settings card"),
    ("settings.column", "Settings form column's greatest width"),
    ("settings.section_gap", "Space between Settings groups"),
    ("settings.row_inset", "A Settings row's side inset"),
    ("settings.row_padding", "A Settings row's vertical padding"),
    ("settings.row", "A Settings row's least height"),
    ("settings.group_radius", "A Settings group card's corner"),
    ("settings.title_air", "Air under a Settings row's second line"),
    ("settings.help_delay", "Seconds the pointer rests before an ⓘ popover opens"),
    ("settings.help_width", "The ⓘ popover's text width"),
    ("settings.secure_width", "A Settings secure field width"),
    ("settings.progress_width", "A Settings progress bar width"),
    ("settings.path_width", "A Settings folder path pop-up's greatest width"),
    ("settings.filter_width", "A Settings filter field's least width"),
    ("settings.value_least", "A Settings shortcut value's least width"),
    ("settings.picker_width", "A visual picker tile's width"),
    ("settings.picker_height", "A visual picker tile's height"),
    ("settings.picker_ring_gap", "Gap between a picker tile and its selection ring"),
    ("settings.picker_ring", "A picker selection ring's width"),
    ("settings.picker_radius", "A picker tile's corner"),
    ("settings.picker_window_radius", "A picker's mini window corner"),
    ("settings.credits_meter", "Settings › Account credits meter thickness"),
    ("settings.credits_chart", "Settings › Account daily credits chart height"),
    ("settings.credits_bar", "A day's bar width in the daily credits chart, at most"),
    ("settings.credits_bar_radius", "The daily credits chart's bar caps' corner"),
    ("settings.credits_today", "Today's marker under the daily credits chart"),
    ("settings.credits_bar_gap", "Least space between the daily credits chart's bars"),
    ("settings.credits_air", "Air above the credits meter and the daily chart"),
    ("settings.poster_symbol", "Placeholder glyph in a project's picture"),
    ("settings.app_icon", "Settings › Agents app mark side"),
    ("settings.app_icon_gap", "Space after a Settings › Agents app mark"),
    ("settings.dark_veil", "Dark Settings sidebar veil over the system material"),
    ("settings.header_weight", "Settings page header weight"),
    ("settings.heading_weight", "Settings group heading and chosen picker label weight"),
    ("settings.group_weight", "Settings sidebar group name weight"),
    ("settings.account_weight", "Settings account name and initial weight"),
    ("settings.tile.body_top", "Section tile: body gradient top"),
    ("settings.tile.body_bottom", "Section tile: body gradient bottom"),
    ("settings.tile.edge", "Section tile: inner edge colour"),
    ("settings.tile.edge_top", "Section tile: inner edge opacity at the top"),
    ("settings.tile.edge_bottom", "Section tile: inner edge opacity at the bottom"),
    ("settings.tile.light", "Section tile: top light colour"),
    ("settings.tile.light_opacity", "Section tile: top light opacity"),
    ("settings.tile.glyph_top", "Section tile: glyph gradient top"),
    ("settings.tile.glyph_bottom", "Section tile: glyph gradient bottom"),
    ("settings.tile.shadow", "Section tile: drop shadow colour"),
    ("settings.tile.shadow_offset", "Section tile: drop shadow offset"),
    ("settings.tile.shadow_blur", "Section tile: drop shadow blur"),
    ("settings.tile.shadow_opacity", "Section tile: drop shadow opacity"),
    ("settings.tile.press", "Section tile: glyph's pressed-in shadow colour"),
    ("settings.tile.press_opacity", "Section tile: glyph's pressed-in shadow opacity"),
    ("settings.tile.account_glyph", "Section tile: signed-out account glyph"),
    ("settings.picker.sky_top", "Picker art: wallpaper sky top"),
    ("settings.picker.sky_mid", "Picker art: wallpaper sky middle"),
    ("settings.picker.sky_bottom", "Picker art: wallpaper sky at the horizon"),
    ("settings.picker.fold", "Picker art: dark fold colour"),
    ("settings.picker.fold_opacity", "Picker art: dark fold opacity"),
    ("settings.picker.glow", "Picker art: low warm glow colour"),
    ("settings.picker.glow_opacity", "Picker art: low warm glow opacity"),
    ("settings.picker.sheen", "Picker art: sheen colour along the fold"),
    ("settings.picker.sheen_opacity", "Picker art: sheen opacity"),
    ("settings.picker.close", "Picker art: mini window close light"),
    ("settings.picker.minimize", "Picker art: mini window minimise light"),
    ("settings.picker.zoom", "Picker art: mini window zoom light"),
    ("settings.picker.window_shadow", "Picker art: mini window shadow opacity"),
    ("settings.picker.window_edge", "Picker art: mini window edge opacity"),
    ("settings.picker.tile_edge", "Picker art: unselected tile's edge opacity"),
    ("text_size.xs", "Text size step 11 pt: secondary text, group names"),
    ("text_size.sm", "Text size step 12 pt: small labels"),
    ("text_size.base", "Text size step 13 pt: the macOS body"),
    ("text_size.lg", "Text size step 15 pt: page headers"),
    ("text_size.xl", "Text size step 17 pt"),
    ("text_size.x2l", "Text size step 20 pt: sheet titles"),
    ("text_size.x3l", "Text size step 22 pt: code digits"),
    ("text_size.x4l", "Text size step 26 pt: the welcome title"),
    ("ink.wash", "Ink alpha: a hovered row's faint wash"),
    ("ink.well", "Ink alpha: a field's or cell's quiet fill"),
    ("ink.edge", "Ink alpha: a well's or hairline's edge"),
    ("ink.tint", "Ink alpha: an accent tint behind a mark"),
    ("welcome.half", "Each half of the welcome window"),
    ("welcome.column", "The welcome column's width"),
    ("welcome.window_scale", "The welcome window picture's scale"),
    ("welcome.window_left", "The welcome window picture's left"),
    ("welcome.window_top", "The welcome window picture's top"),
    ("welcome.list_radius", "The welcome list's corner"),
    ("welcome.list_row", "A welcome list row's least height"),
    ("welcome.list_max_height", "The welcome list's greatest height before it scrolls"),
    ("welcome.list_fade", "The welcome list's edge fade"),
    ("welcome.list_widen", "How much wider than the column the welcome list runs"),
    ("welcome.list_inset", "A welcome list row's side inset"),
    ("welcome.icon_tile", "A welcome list icon's tile"),
    ("welcome.primary_width", "The welcome primary action's width"),
    ("welcome.primary_height", "The welcome primary action's height"),
    ("welcome.logo_top", "The welcome mark's height from the top"),
    ("welcome.actions_top", "Where the welcome actions start"),
    ("welcome.actions_room", "Room left above the welcome actions"),
    ("welcome.sheet_width", "Sign-in sheet width"),
    ("welcome.sheet_height", "Sign-in sheet first height"),
    ("welcome.sheet_padding", "Sign-in sheet column inset"),
    ("welcome.sheet_control", "Sign-in sheet controls' height"),
    ("welcome.sheet_tile", "Sign-in sheet tile side"),
    ("welcome.sheet_foot", "Cancel's line above the sheet's bottom"),
    ("welcome.sheet_foot_gap", "Cancel's line under the last control"),
    ("welcome.cell_width", "A code cell width"),
    ("welcome.cell_height", "A code cell height"),
    ("welcome.field_height", "The welcome email well's height"),
    ("welcome.field_radius", "The welcome well's and cells' corner"),
    (
        "metrics.agent_attachment",
        "A row of the files a reply names",
    ),
    (
        "metrics.agent_preview",
        "An attachment preview's height, in the composer and beside others in a message",
    ),
    (
        "metrics.agent_attachment_sent",
        "The poster of a file a reply names",
    ),
    (
        "colors.timeline_selected",
        "Accent tint for selected timeline layer rows",
    ),
    (
        "colors.timeline_selected_hover",
        "Stronger accent tint for hovered selected timeline layer rows",
    ),
    (
        "colors.window",
        "Chrome tone: the window ground under the toolbar, sidebar and status bar, around the content",
    ),
    (
        "colors.panel",
        "Content tone: every docked work surface, Home's sheet and sheet content",
    ),
    (
        "colors.panel_secondary",
        "Recessed band inside a panel: timeline layer column, ruler",
    ),
    (
        "colors.viewer",
        "Viewer surround; the darkest neutral so footage reads true",
    ),
    (
        "colors.field",
        "Value wells, text fields, segmented control track",
    ),
    (
        "colors.floating",
        "Solid fallback for floating surfaces; lifted above panel",
    ),
    (
        "colors.hover",
        "Pointer hover fill on rows and borderless buttons",
    ),
    ("colors.separator", "Hairline separators and panel edges"),
    ("colors.text", "Primary text and glyphs"),
    ("colors.secondary", "Row labels, secondary text"),
    ("colors.muted", "Captions, metadata, placeholder, units"),
    (
        "colors.accent",
        "Powermove orange: primary button, playhead, selection marks",
    ),
    ("colors.selected_text", "Text and glyphs on an accent fill"),
    (
        "colors.selected_fill",
        "Neutral selected row / segment fill",
    ),
    (
        "colors.selected_secondary",
        "Metadata on a selected row (muted fails there)",
    ),
    ("colors.selected_danger", "Danger words on a selected row"),
    ("colors.focus", "Keyboard focus ring"),
    (
        "colors.accent_text",
        "Accent as text or a thin mark on panels (4.5:1)",
    ),
    (
        "colors.accent_wash",
        "Opaque accent tint: drop targets, active guide bed",
    ),
    (
        "colors.verified",
        "A verified publisher's seal (Store), the system blue",
    ),
    ("colors.danger", "Destructive and error text, offline media"),
    (
        "colors.viewer_guide",
        "Ruler guides over the viewer's picture",
    ),
    ("colors.viewer_grid", "The viewer's grid over the picture"),
    ("colors.warning", "Warnings, missing-but-recoverable states"),
    ("colors.success", "Completed, online, rendered"),
    (
        "colors.scope_red",
        "Red channel scope trace on the dark viewer",
    ),
    (
        "colors.scope_green",
        "Green channel scope trace on the dark viewer",
    ),
    (
        "colors.scope_blue",
        "Blue channel scope trace on the dark viewer",
    ),
    (
        "colors.channel_red",
        "Red channel ink on panels (curves, channel values)",
    ),
    (
        "colors.channel_green",
        "Green channel ink on panels (curves, channel values)",
    ),
    (
        "colors.channel_blue",
        "Blue channel ink on panels (curves, channel values)",
    ),
    (
        "colors.media_badge",
        "Badge fill over media (duration, offline); always dark",
    ),
    (
        "colors.labels.blue",
        "Label: text and captions",
    ),
    (
        "colors.labels.violet",
        "Label: groups and nested compositions",
    ),
    ("colors.labels.orange", "Label: shapes, solids, effects and models"),
    ("colors.labels.red", "Label: user colour"),
    ("colors.labels.yellow", "Label: images"),
    ("colors.labels.green", "Label: audio"),
    ("colors.labels.teal", "Label: video"),
    ("colors.labels.gray", "Label: nulls, lights, cameras and adjustments"),
    ("metrics.gap", "Gap between panels and to the window edge"),
    ("metrics.inset", "Content inset inside a panel"),
    ("metrics.panel_radius", "Panel corner radius"),
    (
        "metrics.control_radius",
        "Control radius inside a panel (panel radius − gap)",
    ),
    (
        "metrics.inner_radius",
        "Control nested in a control (segment in a track)",
    ),
    (
        "metrics.capsule_radius",
        "Toolbar capsule radius (height ÷ 2)",
    ),
    (
        "metrics.header",
        "Panel header, viewer bar and timeline header height",
    ),
    ("metrics.row", "Inspector and list row height"),
    ("metrics.status", "Status bar height"),
    ("metrics.toolbar", "Unified toolbar height"),
    (
        "metrics.titlebar",
        "Title bar band of a plain panel window; content starts below it",
    ),
    ("metrics.toolbar_title_width", "Document title slot width"),
    ("metrics.toolbar_title_line", "Document title line height"),
    (
        "metrics.control",
        "Standalone control height (buttons, popups)",
    ),
    ("metrics.field", "Value well height inside a row"),
    (
        "metrics.value_column",
        "Least width of an inspector row's value column",
    ),
    (
        "metrics.align_well",
        "Least width of an alignment well: three cells at the least hit target",
    ),
    (
        "metrics.value_column_most",
        "Most width of a capped inspector row's value column (Effect Controls)",
    ),
    (
        "metrics.timeline_value_column",
        "Width of a timeline property row's values",
    ),
    (
        "metrics.label_column",
        "Most an inspector row's label takes before its value",
    ),
    ("metrics.inspector_row", "Inspector row height"),
    ("metrics.keyframe", "Keyframe diamond size"),
    (
        "metrics.border",
        "Separator thickness (Increase Contrast doubles it)",
    ),
    ("metrics.min_panel", "Smallest panel extent"),
    (
        "metrics.panel_drag_threshold",
        "Travel before a panel header or tab drags",
    ),
    ("metrics.panel_least", "Least height of a docked panel"),
    ("metrics.column_least", "Narrowest side column"),
    ("metrics.column_most", "Widest side column"),
    (
        "metrics.percent_field",
        "A percentage beside what it qualifies (a colour's opacity)",
    ),
    ("metrics.band_least", "Least height of the timeline's dock"),
    (
        "metrics.band_room",
        "Height the timeline's dock leaves above it",
    ),
    (
        "metrics.edge_strip",
        "Width of a side drop strip where no dock stands",
    ),
    (
        "metrics.edge_strip_bottom",
        "Height of the bottom drop strip where no dock stands",
    ),
    (
        "metrics.dock_reach",
        "How far outside a dock a dragged panel still drops into it",
    ),
    (
        "metrics.splitter_dead_zone",
        "Travel before a splitter between panels resizes",
    ),
    (
        "metrics.splitter_glow",
        "Length of the glow that follows the pointer along a splitter",
    ),
    (
        "metrics.splitter_glow_width",
        "Thickness of the splitter glow",
    ),
    (
        "metrics.splitter_reach",
        "How far a dock divider's grab reaches into the panels beside its gap",
    ),
    ("metrics.min_center", "Smallest viewer extent"),
    ("metrics.keyboard_step", "Splitter arrow-key step"),
    (
        "metrics.drag_threshold",
        "Pointer travel before a drag starts",
    ),
    ("metrics.window_width", "Default window width"),
    ("metrics.window_height", "Default window height"),
    (
        "metrics.message_inset",
        "Leading room beside a person's message in the Agent conversation",
    ),
    ("metrics.channel_strip", "Mixer channel strip width"),
    ("metrics.fader_knob", "Mixer fader knob height"),
    ("metrics.welcome_width", "Welcome window width"),
    ("metrics.welcome_height", "Welcome window height"),
    (
        "metrics.mark_bracket",
        "Width of In and Out brackets on rulers and scrubbers",
    ),
    ("metrics.sync_badge", "Linked-clip sync badge height"),
    (
        "metrics.viewer_3d_labels",
        "Minimum viewer width for labels in the 3D toolbar",
    ),
    (
        "metrics.viewer_3d_collapse",
        "Viewer width below which the 3D toolbar becomes one pull-down",
    ),
    ("metrics.min_width", "Minimum window width"),
    ("metrics.min_height", "Minimum window height"),
    ("metrics.palette_width", "Command palette width"),
    ("metrics.palette_height", "Command palette maximum height"),
    ("metrics.field_menu_width", "Field menu width"),
    ("metrics.field_menu_height", "Field menu maximum height"),
    ("metrics.chooser_rail", "Agent chooser harness rail width"),
    ("metrics.chooser_list", "Agent chooser model list width"),
    ("metrics.chooser_height", "Agent chooser height"),
    ("metrics.chooser_mark", "Agent chooser mark size (rail, rows)"),
    ("metrics.settings_width", "Settings window width"),
    ("metrics.settings_height", "Settings window height"),
    ("metrics.settings_sidebar", "Settings sidebar width"),
    (
        "metrics.settings_column",
        "Settings form column's greatest width, insets included",
    ),
    (
        "metrics.settings_poster_width",
        "Settings project header poster width",
    ),
    (
        "metrics.settings_poster_height",
        "Settings project header poster height",
    ),
    (
        "metrics.settings_text_field",
        "Settings row text field width",
    ),
    (
        "metrics.settings_number_field",
        "Settings row number field width, its unit included",
    ),
    (
        "metrics.store_column",
        "Store content column's greatest width",
    ),
    ("metrics.menu_inset", "Menu and palette row inset"),
    ("metrics.menu_row", "Palette row height"),
    ("metrics.track_row", "Timeline layer row"),
    ("metrics.property_row", "Timeline property sub-row"),
    ("metrics.ruler", "Timeline ruler height"),
    ("metrics.viewer_ruler", "The viewer's ruler bands"),
    ("metrics.grade_wheel", "A colour wheel's least diameter"),
    (
        "metrics.grade_wheel_max",
        "A colour wheel's greatest diameter in a wide panel",
    ),
    (
        "metrics.grade_pair",
        "Least width of two colour wheels side by side on their plates",
    ),
    (
        "metrics.grade_pair_max",
        "Most width of two colour wheel plates side by side",
    ),
    (
        "metrics.grade_field",
        "Room for a colour wheel master's number beside its strip",
    ),
    (
        "metrics.curve_editor",
        "The curve editor's least graph height",
    ),
    (
        "metrics.curve_strip",
        "The Easing curve's height before its controls are opened",
    ),
    (
        "metrics.curve_editor_max",
        "The curve editor's greatest graph height in a wide panel",
    ),
    (
        "metrics.curve_editor_wide",
        "The curve editor's greatest width in a wide panel",
    ),
    (
        "metrics.easing_preset_columns",
        "Equal-width columns in each Easing preset family",
    ),
    ("metrics.layer_column", "Timeline layer list column width"),
    ("metrics.clip_radius", "Timeline clip bar corner radius"),
    ("metrics.playhead", "Playhead line width"),
    ("metrics.symbol_toolbar", "SF Symbol size in toolbar items"),
    ("metrics.symbol_panel", "SF Symbol size in panel headers"),
    ("metrics.symbol_inline", "SF Symbol size inside rows"),
    ("metrics.status_workspace_symbol", "Compact chevron in the status strip"),
    (
        "metrics.symbol_action",
        "SF Symbol size of a surface's one primary action glyph",
    ),
    ("metrics.hit", "Minimum pointer target"),
    ("metrics.popover_width", "Default popover width"),
    ("metrics.color_picker_plane_height", "Height of the colour saturation plane and vertical tracks"),
    ("metrics.color_picker_plane_width", "Width of the colour saturation and brightness plane"),
    ("metrics.color_picker_track", "Width of the colour hue and opacity tracks"),
    ("metrics.color_picker_width", "Width of the shared anchored colour picker"),

    (
        "metrics.popover_radius",
        "Corner of popovers Powermove frames itself (agent popover)",
    ),
    ("metrics.sheet_width", "Default sheet width"),
    ("metrics.agent_width", "Default agent panel width"),
    (
        "metrics.agent_height",
        "Agent popover height when the window has room",
    ),
    (
        "metrics.agent_gap",
        "Space between turns in the Agent conversation",
    ),
    ("metrics.tree_indent", "Indent per outline level"),
    (
        "metrics.timeline_indent",
        "Timeline layer nesting indent per depth, capped at four levels",
    ),
    (
        "metrics.kind_badge",
        "Layer-kind badge square in the timeline and Project list",
    ),
    (
        "metrics.thumbnail_min",
        "Minimum Project grid thumbnail width",
    ),
    (
        "metrics.sheet_inset",
        "Content inset inside sheets and Settings panes",
    ),
    (
        "metrics.sheet_value_column",
        "Shared value column in sheets",
    ),
    (
        "metrics.sheet_width_wide",
        "Width of wide sheets: Export, Expression",
    ),
    (
        "metrics.composer_max_lines",
        "Agent composer grows to this many lines, then scrolls",
    ),
    (
        "metrics.composer_radius",
        "Agent composer corner, concentric in its panel",
    ),
    (
        "metrics.composer_popover_radius",
        "Agent composer corner, concentric in the popover",
    ),
    (
        "metrics.composer_control",
        "Agent composer control row height, its + button and Send circle",
    ),
    (
        "metrics.composer_add_symbol",
        "Agent composer thin + glyph square",
    ),
    (
        "metrics.composer_symbol",
        "Agent composer Send arrow, Stop square and model chevron",
    ),
    ("metrics.group_radius", "Settings grouped-form card corner"),
    ("metrics.form_row", "Minimum Settings row height"),
    (
        "metrics.section_gap",
        "Space above each Settings section after the first",
    ),
    (
        "metrics.gizmo_handle",
        "Transform handle and path vertex square",
    ),
    (
        "metrics.gizmo_keyline",
        "Gizmo stroke and keyline width over the image",
    ),
    ("metrics.rotation_stem", "Rotation handle stem length"),
    (
        "metrics.rotate_reach",
        "Turn zone past a transform box corner",
    ),
    ("metrics.anchor_mark", "Anchor point crosshair circle"),
    ("metrics.transform_anchor", "Transform box anchor ring"),
    (
        "metrics.gizmo_halo",
        "Transform box hairline and anchor shadow opacity",
    ),
    (
        "metrics.gizmo_halo_radius",
        "Transform box hairline and anchor shadow blur",
    ),
    (
        "metrics.gizmo_frame_opacity",
        "Transform box hairline and anchor opacity",
    ),
    (
        "metrics.gizmo_hover_opacity",
        "Viewer hover outline opacity",
    ),
    ("metrics.transform_handle", "Transform handle square"),
    (
        "metrics.transform_handle_hover",
        "Transform handle under the pointer",
    ),
    (
        "metrics.transform_handle_radius",
        "Transform handle corner radius",
    ),
    (
        "metrics.transform_handle_edge",
        "Transform handle edge opacity",
    ),
    (
        "metrics.transform_handle_shadow",
        "Transform handle shadow opacity",
    ),
    (
        "metrics.transform_handle_shadow_hover",
        "Transform handle shadow opacity under the pointer",
    ),
    (
        "metrics.transform_handle_blur",
        "Transform handle shadow blur",
    ),
    (
        "metrics.transform_handle_blur_hover",
        "Transform handle shadow blur under the pointer",
    ),
    (
        "metrics.transform_handle_drop",
        "Transform handle shadow drop",
    ),
    ("metrics.tangent_end", "Bézier tangent end circle"),
    ("metrics.checker", "Transparency checkerboard square"),
    (
        "metrics.pasteboard_opacity",
        "Opacity of selected layers drawn outside the frame",
    ),
    (
        "metrics.status_dot",
        "Attention dot and drop insertion-line end circle",
    ),
    (
        "metrics.text_padding",
        "Vertical text padding in bubbles, the composer and code blocks",
    ),
    ("metrics.drop_stroke", "Drop-target inner stroke"),
    (
        "metrics.drag_opacity",
        "Opacity of a drag source left in place",
    ),
    (
        "metrics.media_badge_opacity",
        "Opacity of the media badge fill",
    ),
    (
        "metrics.media_inset",
        "Project tile badges and actions from the tile edge; badge padding; tile-to-name gap",
    ),
    (
        "metrics.media_badge_height",
        "Height of a Project tile's duration and status badges",
    ),
    ("metrics.media_ring", "Selection ring inside a Project tile"),
    (
        "metrics.media_glyph",
        "Media kind glyph on a Project tile without a picture",
    ),
    (
        "metrics.media_folder_glyph",
        "Folder glyph on a Project folder tile",
    ),
    (
        "metrics.media_row_thumb_width",
        "Width of a Project list row's leading thumbnail",
    ),
    (
        "metrics.media_row_thumb_height",
        "Height of a Project list row's leading thumbnail",
    ),
    (
        "metrics.media_comp_inset",
        "A composition's frame inside its Project tile",
    ),
    (
        "metrics.media_frame_radius",
        "Corner radius of the composition frame inside a Project tile",
    ),
    (
        "metrics.media_small_radius",
        "Corner radius of compact Project thumbnails",
    ),
    (
        "metrics.media_open_dot_inset",
        "Inset of the open-composition indicator from the tile corner",
    ),
    (
        "metrics.media_tint_opacity",
        "Red or accent wash over a Project tile needing attention",
    ),
    (
        "metrics.media_offline_opacity",
        "A missing file's remembered picture under its badge",
    ),
    (
        "metrics.media_loading_opacity",
        "A Project tile's picture while its media loads",
    ),
    (
        "typography.minimum",
        "Smallest text anywhere: captions, ruler, status bar",
    ),
    (
        "typography.body",
        "Dense UI text: values, list rows, menus in panels",
    ),
    ("typography.label", "Inspector row labels"),
    (
        "typography.title",
        "Panel titles, section headings, window title (semibold)",
    ),
    ("typography.display", "Empty-state and onboarding display"),
    (
        "typography.reading",
        "Prose: agent replies, sheet explanations, Settings",
    ),
    (
        "typography.heading",
        "Sheet and Settings pane headings (semibold)",
    ),
    (
        "typography.timecode",
        "Transport timecode (medium, tabular figures)",
    ),
    ("typography.regular_weight", "Regular weight"),
    (
        "typography.medium_weight",
        "Medium weight: tabs, timecode, values being edited",
    ),
    (
        "typography.semibold_weight",
        "Emphasis weight of panel titles and section headings (medium)",
    ),
    (
        "typography.display_weight",
        "Weight of Heading and Display, the only semibold text",
    ),
    (
        "typography.dense_leading",
        "Line height multiplier for dense UI",
    ),
    (
        "typography.reading_leading",
        "Line height multiplier for prose",
    ),
    ("typography.text_optical_size", "Optical size for text"),
    (
        "typography.display_optical_size",
        "Optical size for display",
    ),
    ("motion.enter", "Spring response for appearing surfaces (s)"),
    ("motion.bounce", "Spring bounce for appearing surfaces"),
    ("motion.exit", "Fade-out for dismissed surfaces (s)"),
    (
        "motion.menu_fade",
        "Palette and pop-up menu fade in and out (s)",
    ),
    ("motion.reduced", "Cross-fade used under Reduce Motion (s)"),
    (
        "motion.start_scale",
        "Scale an appearing surface starts from",
    ),
    (
        "motion.interaction",
        "Hover, press and selection feedback (s)",
    ),
    (
        "motion.wheel_rest",
        "Pointer rest before the scroll wheel edits a hovered value (s)",
    ),
    (
        "motion.overlay_idle",
        "Still time before the Focus overlay capsule fades (s)",
    ),
    (
        "motion.tooltip_delay",
        "Delay before a tooltip appears for hover or keyboard focus (s)",
    ),
    (
        "motion.tooltip_warm",
        "Time window for an immediate tooltip swap to a neighbouring control (s)",
    ),
    (
        "motion.note_hold",
        "Time a status note holds before the status line returns (s)",
    ),
    (
        "translucency.window",
        "Chrome tint over the behind-window blur: title bar, sidebar and the ground around the content, one tone (1 = solid)",
    ),
    (
        "translucency.panel",
        "Content panel over the chrome (1 = solid: light content is solid paper)",
    ),
    (
        "translucency.ground",
        "Window tint over the behind-window blur, darker than `window` so panels step above the composite",
    ),
    ("translucency.edge", "Panel hairline edge in `text` ink"),
    (
        "translucency.line",
        "Header, column and status dividers in `text` ink",
    ),
    ("translucency.tick_minor", "Minor ruler tick, as `text` ink"),
    (
        "translucency.tick_major",
        "Labelled ruler tick, as `text` ink",
    ),
    (
        "translucency.grid",
        "Time grid under the timeline tracks, as `text` ink",
    ),
    (
        "translucency.offline_hatch",
        "Media Offline hatch on timeline clips, as `danger` ink",
    ),
    (
        "translucency.hover",
        "Hover wash and soft fills, as `text` ink",
    ),
    (
        "translucency.selected",
        "Neutral on state of a tab or segment, as `text` ink",
    ),
    ("translucency.pressed", "Pressed wash, as `text` ink"),
    ("translucency.faint", "Third text step, as `text` ink"),
    (
        "translucency.glass_tint",
        "Window-colour tint on system glass that carries labels",
    ),
    (
        "translucency.glass_menu",
        "Floating colour under a palette's or menu's rows on system glass",
    ),
    (
        "colors.faint",
        "Placeholders, shortcut hints, disabled labels (derived)",
    ),
    (
        "colors.raised",
        "Raised neutral surface: selected segment or tab, neutral button, card (derived)",
    ),
    (
        "metrics.dock_gap",
        "Space between docked panels and to the window edge",
    ),
    ("metrics.sidebar", "Sidebar width of Home and Settings"),
    ("typography.heading_tracking", "Tracking of headings (pt)"),
    (
        "typography.display_tracking",
        "Tracking of screen titles (pt)",
    ),
    (
        "space.hair",
        "Spacing scale: pill inset, icon-to-edge nudge",
    ),
    ("space.xs", "Spacing scale: icon to label, stacked text"),
    ("space.sm", "Spacing scale: between related controls"),
    ("space.md", "Spacing scale: between panels, control padding"),
    ("space.lg", "Spacing scale: panel and card inset"),
    ("space.xl", "Spacing scale: between groups"),
    ("space.xxl", "Spacing scale: screen margins"),
    ("space.section", "Spacing scale: between sections"),
    ("radius.base", "Radius scale base"),
    ("radius.xs", "Checkbox, kind badge (base)"),
    (
        "radius.sm",
        "Wells, segments, menu rows: the smallest control corner",
    ),
    ("radius.md", "Buttons, fields, tabs, pill tracks"),
    ("radius.lg", "Panels, cards, menus"),
    ("radius.xl", "Popovers, sheets, the palette"),
    ("radius.window", "The window's own corner (system-owned)"),
    (
        "radius.smoothing",
        "Continuous-corner smoothing of `lg` and larger surfaces",
    ),
    (
        "colors.fill",
        "Soft neutral fill: segmented tracks, search fields (derived)",
    ),
    (
        "colors.fill_strong",
        "Selected tab or segment over a raised track, never the accent (derived)",
    ),
    ("metrics.tab", "Text tab and full-height segmented control"),
    ("metrics.comp_tab_height", "Composition tab height"),
    ("metrics.comp_tab_leading", "Composition tab leading padding"),
    ("metrics.comp_tab_trailing", "Composition tab trailing padding"),
    ("metrics.comp_tab_close", "Composition tab close button width"),
    ("metrics.comp_tab_gap", "Gap between composition tabs"),
    ("metrics.comp_tab_content_gap", "Gap between composition tab label and close button"),
    ("metrics.export_job_row", "Two-line export job row height"),
    ("metrics.export_job_progress_width", "Inline export job progress width"),
    ("metrics.export_job_progress_height", "Inline export job progress stroke"),
    (
        "metrics.sheet_body_max",
        "Tallest sheet option body before it scrolls",
    ),
    (
        "metrics.export_preview",
        "Export progress sheet's picture of the frame last encoded",
    ),
    (
        "metrics.segment_radius",
        "Segment and tab corner inside a pill (concentric)",
    ),
    ("colors.hairline", "Opaque control and card edge (derived)"),
    (
        "colors.composer_send_idle",
        "Agent composer Send circle with nothing to send (derived)",
    ),
    (
        "metrics.pill_radius",
        "Segmented track and tab-strip corner",
    ),
    (
        "metrics.pill_inset",
        "Track-to-segment padding and segment gap",
    ),
];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../..")
}

fn flatten(prefix: &str, v: &Value, out: &mut Vec<(String, Value)>) {
    match v {
        Value::Object(map) => {
            // Sorted, so the table is identical whether or not another crate in the
            // build turns on serde_json's `preserve_order` feature.
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            for (k, v) in entries {
                let key = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten(&key, v, out)
            }
        }
        _ => out.push((prefix.to_string(), v.clone())),
    }
}

fn leaves(t: &Tokens) -> Vec<(String, Value)> {
    let v = serde_json::to_value(t).unwrap();
    let mut out = Vec::new();
    for group in [
        "colors",
        "metrics",
        "space",
        "radius",
        "typography",
        "motion",
        "translucency",
        "settings",
        "text_size",
        "ink",
        "welcome",
    ] {
        flatten(group, &v[group], &mut out);
    }
    out
}

fn show(key: &str, v: &Value) -> String {
    let art = key.starts_with("settings.tile.") || key.starts_with("settings.picker.");
    if key.starts_with("colors.") || key == "translucency.ground" || (art && v.is_u64()) {
        format!("`#{:06X}`", v.as_u64().unwrap())
    } else {
        let n = v.as_f64().unwrap();
        let n = (n * 1000.).round() / 1000.;
        format!("{n}")
    }
}

fn variants() -> [Tokens; 4] {
    let ic = Accessibility {
        increase_contrast: true,
        ..Default::default()
    };
    [
        Tokens::new(Scheme::Light, Accessibility::default()),
        Tokens::new(Scheme::Dark, Accessibility::default()),
        Tokens::new(Scheme::Light, ic),
        Tokens::new(Scheme::Dark, ic),
    ]
}

fn table() -> String {
    let all = variants().map(|t| leaves(&t));
    let mut s = String::from(
        "| Token | Role | Light | Dark | Light, Increase Contrast | Dark, Increase Contrast |\n|---|---|---|---|---|---|\n",
    );
    for (i, (key, _)) in all[0].iter().enumerate() {
        let role = ROLES
            .iter()
            .find(|(k, _)| k == key)
            .unwrap_or_else(|| panic!("{key} has no role sentence in tests/spec.rs"))
            .1;
        let cells: Vec<_> = all.iter().map(|l| show(key, &l[i].1)).collect();
        s += &format!("| `{key}` | {role} | {} |\n", cells.join(" | "));
    }
    s
}

#[test]
fn token_table_matches_spec_doc() {
    let path = root().join("docs/native/design/tokens.md");
    let doc = std::fs::read_to_string(&path).expect("docs/native/design/tokens.md");
    let (begin, end) = ("<!-- tokens:begin -->\n", "<!-- tokens:end -->");
    let a = doc.find(begin).expect("begin marker") + begin.len();
    let b = doc.find(end).expect("end marker");
    let generated = table();
    if std::env::var_os("PM_UPDATE_DESIGN_SNAPSHOT").is_some() {
        let next = format!("{}{}{}", &doc[..a], generated, &doc[b..]);
        std::fs::write(&path, next).unwrap();
        return;
    }
    assert_eq!(
        doc[a..b],
        generated,
        "tokens.md is stale: run PM_UPDATE_DESIGN_SNAPSHOT=1 cargo test -p pm-design"
    );
    for (key, _) in ROLES {
        assert!(
            leaves(&variants()[0]).iter().any(|(k, _)| k == key),
            "role for a token that no longer exists: {key}"
        );
    }
}

fn lum(c: u32) -> f64 {
    let ch = |s: u32| {
        let v = ((c >> s) & 255) as f64 / 255.;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
}
fn contrast(a: u32, b: u32) -> f64 {
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[test]
fn contrast_rules_from_language() {
    for t in variants() {
        let c = &t.colors;
        let ic = t.accessibility.increase_contrast;
        let name = format!("{:?} ic={ic}", t.scheme);
        for (bg_name, bg) in [
            ("panel", c.panel),
            ("field", c.field),
            ("floating", c.floating),
            ("window", c.window),
        ] {
            let text_floor = if ic { 7. } else { 4.5 };
            assert!(contrast(c.text, bg) >= 7., "{name}: text on {bg_name}");
            assert!(
                contrast(c.secondary, bg) >= text_floor,
                "{name}: secondary on {bg_name}"
            );
            assert!(contrast(c.muted, bg) >= 4.5, "{name}: muted on {bg_name}");
        }
        for (what, fg) in [
            ("accent_text", c.accent_text),
            ("danger", c.danger),
            ("warning", c.warning),
            ("success", c.success),
        ] {
            assert!(contrast(fg, c.panel) >= 4.5, "{name}: {what} on panel");
            assert!(contrast(fg, c.field) >= 4.3, "{name}: {what} on field");
        }
        assert!(
            contrast(c.selected_text, c.accent) >= 3.0,
            "{name}: label on accent fill (bold 13 pt = large text)"
        );
        assert!(
            contrast(c.accent, c.panel) >= 3.0,
            "{name}: accent mark on panel"
        );
        assert!(
            contrast(c.text, c.selected_fill) >= 7.,
            "{name}: selected row"
        );
        for (what, ink) in [
            ("metadata", c.selected_secondary),
            ("danger words", c.selected_danger),
        ] {
            assert!(
                contrast(ink, c.selected_fill) >= 4.5,
                "{name}: {what} on a selected row"
            );
        }
        for (label, fill) in Labels::NAMES.iter().zip(c.labels.all()) {
            assert!(
                contrast(c.text, fill) >= 7.,
                "{name}: text on {label} label"
            );
        }
        if ic {
            assert!(
                contrast(c.separator, c.panel) >= 3.,
                "{name}: IC separators"
            );
            assert_eq!(t.metrics.border, 2.);
        }
        // Elevation: floating surfaces sit above panels, panels above the window,
        // and the viewer is the deepest neutral in dark.
        if t.scheme == Scheme::Dark {
            assert!(lum(c.floating) > lum(c.panel) && lum(c.panel) > lum(c.window));
            assert!(lum(c.viewer) <= lum(c.window));
            assert!(lum(c.field) > lum(c.panel));
        } else {
            assert!(lum(c.floating) >= lum(c.panel) && lum(c.panel) > lum(c.window));
        }
    }
}

#[test]
fn neutrals_are_one_ink_over_a_ground() {
    for t in variants() {
        let c = &t.colors;
        // No neutral carries more chroma than its appearance's ink and grounds.
        for v in [
            c.window,
            c.panel,
            c.panel_secondary,
            c.viewer,
            c.field,
            c.floating,
            c.hover,
            c.separator,
            c.text,
            c.secondary,
            c.muted,
            c.faint,
            c.raised,
            c.selected_fill,
            c.fill,
            c.fill_strong,
            c.hairline,
            c.focus,
        ] {
            let (_, chroma, _) = pm_design::color::to_oklch(v);
            assert!(chroma < 0.016, "#{v:06x} is tinted ({chroma:.3})");
        }
        // The text steps descend toward the panel: text, secondary, muted, faint.
        let steps = [c.text, c.secondary, c.muted, c.faint].map(|v| contrast(v, c.panel));
        assert!(steps.windows(2).all(|w| w[0] > w[1]), "{steps:?}");
        assert!(steps[3] >= 2., "faint still reads as text");
    }
    // Dark is deep stone, light is cool paper: the identity v1 established.
    let panel = |scheme| pm_design::color::to_oklch(Colors::of(scheme).panel);
    assert!((250. ..300.).contains(&panel(Scheme::Light).2));
    let dark = Colors::of(Scheme::Dark);
    for ground in [dark.window, dark.panel, dark.panel_secondary, dark.viewer, dark.floating] {
        let (_, _, hue) = pm_design::color::to_oklch(ground);
        assert!((30. ..90.).contains(&hue), "#{ground:06x} left the stone hue ({hue:.0})");
    }
    // A panel is one small step above the window: seen, never a jump.
    let step = panel(Scheme::Dark).0 - pm_design::color::to_oklch(dark.window).0;
    assert!((0.03..0.05).contains(&step), "{step:.3}");
    assert_eq!(pm_design::color::oklch(1., 0., 0.), 0xffffff);
    assert_eq!(pm_design::color::oklch(0., 0., 0.), 0x000000);
}

#[test]
fn concentric_radii_and_grid() {
    for t in variants() {
        let m = t.metrics;
        // Concentric radii apply only inside an outer corner's curve. Panel
        // content sits `inset` in, clear of the panel corner, so controls keep
        // their own radius and are never rounder than the panel.
        assert!(m.inset >= m.panel_radius, "controls clear the panel corner");
        assert!(m.control_radius <= m.panel_radius, "control nests in panel");
        assert!(m.inner_radius <= m.control_radius - 2.);
        // The composer sits `text_padding` inside its panel or popover.
        assert_eq!(
            m.composer_radius,
            t.radius.nested(m.panel_radius, m.text_padding)
        );
        assert_eq!(
            m.composer_popover_radius,
            t.radius.nested(m.popover_radius, m.text_padding)
        );
        assert_eq!(m.inner_radius, t.radius.nested(m.panel_radius, m.gap));
        assert_eq!(m.media_small_radius, m.inner_radius - m.pill_inset);
        assert_eq!(
            m.media_frame_radius,
            (m.control_radius - m.media_comp_inset).max(2.)
        );
        assert_eq!(m.panel_radius - m.text_padding, t.radius.xs);
        let r = t.radius;
        assert_eq!(
            (r.xs, r.sm, r.md, r.lg, r.xl),
            (r.base, r.base * 1.5, r.base * 2., r.base * 3., r.base * 4.),
            "one scale from one base"
        );
        assert_eq!(r.nested(r.lg, t.space.xs), r.md, "child = parent − inset");
        assert_eq!(
            r.nested(r.md, t.space.md),
            r.sm,
            "never below the smallest corner"
        );
        assert!(m.dock_gap <= m.inset);
        assert_eq!(
            m.segment_radius,
            m.pill_radius - m.pill_inset,
            "segments are concentric"
        );
        assert_eq!(m.tab, m.control, "a tab strip lines up with push buttons");
        assert_eq!(
            m.capsule_radius * 2.,
            34.,
            "toolbar capsules are 34 pt tall"
        );
        assert!(m.field < m.row && m.control <= m.row);
        assert!(m.hit >= 24.);
        for v in [
            m.gap,
            m.inset,
            m.header,
            m.row,
            m.toolbar,
            m.track_row,
            m.ruler,
        ] {
            assert_eq!(v % 2., 0., "{v} is off the 2 pt grid");
        }
        let ty = t.typography;
        assert!(ty.minimum >= 11.);
        assert!(ty.reading > ty.body && ty.heading > ty.title && ty.display > ty.heading);
    }
}

#[test]
fn materials_follow_hig() {
    let t = Tokens::new(Scheme::Dark, Accessibility::default());
    for s in [
        Surface::Toolbar,
        Surface::FloatingBar,
        Surface::Popover,
        Surface::ViewerOverlay,
        Surface::Sheet,
        Surface::Menu,
        Surface::Palette,
    ] {
        assert_eq!(t.material(s), Material::Glass, "{s:?}");
    }
    for s in [
        Surface::Viewer,
        Surface::Timeline,
        Surface::InspectorRow,
        Surface::List,
        Surface::Panel,
        Surface::AgentPanel,
        Surface::StatusBar,
    ] {
        assert_eq!(
            t.material(s),
            Material::Solid,
            "{s:?} holds dense content"
        );
    }
}

#[test]
fn theme_patch_cannot_beat_increase_contrast() {
    let mut t = Tokens::new(
        Scheme::Dark,
        Accessibility {
            increase_contrast: true,
            ..Default::default()
        },
    );
    t.apply_patch([
        ("colors.separator", 0x222222 as f64),
        ("metrics.border", 0.5),
        ("colors.accent", 0x123456 as f64),
    ])
    .unwrap();
    assert!(
        contrast(t.colors.separator, t.colors.panel) >= 3.,
        "a patched separator is raised back to 3:1"
    );
    assert_eq!(t.metrics.border, 2.);
    assert_eq!(t.colors.accent, 0x123456);
    let before = t.clone();
    assert!(t.apply_patch([("colors.accent", 1.5)]).is_err());
    assert!(t.apply_patch([("colors.nope", 1.)]).is_err());
    assert!(t.apply_patch([("metrics.gap", f64::NAN)]).is_err());
    assert_eq!(t, before, "a failed patch changes nothing");
}

#[test]
fn theme_pipeline_targets_exist() {
    let src = std::fs::read_to_string(root().join("apps/native/js/themes/tokens.mjs")).unwrap();
    let a = src.find("const native = {").expect("native map");
    let b = a + src[a..].find("\n};").unwrap();
    let mut seen = 0;
    for part in src[a..b].split('"') {
        if part.contains('.')
            && part
                .chars()
                .all(|c| c.is_ascii_lowercase() || c == '.' || c == '_')
        {
            assert!(
                Tokens::PATCHABLE.contains(&part),
                "themes/tokens.mjs targets {part}, which pm-design cannot patch"
            );
            seen += 1;
        }
    }
    assert!(seen >= 20, "parsed only {seen} targets");
}

#[test]
fn every_patchable_field_reads_back() {
    let mut t = Tokens::new(Scheme::Light, Accessibility::default());
    for name in Tokens::PATCHABLE {
        assert!(t.field(name).is_some(), "{name} has no getter");
    }
    assert_eq!(t.field("metrics.gap"), Some(t.metrics.gap as f64));
    assert_eq!(t.field("colors.nope"), None);
    t.apply_patch([("colors.accent", 0x123456 as f64)]).unwrap();
    assert_eq!(t.field("colors.accent"), Some(0x123456 as f64));
}

#[test]
fn surface_tokens_match_opus_spec_in_every_appearance() {
    let doc = std::fs::read_to_string(root().join("docs/native/design/surfaces/README.md"))
        .expect("surface spec");
    let section = doc
        .split("## 7. New tokens requested by these specs")
        .nth(1)
        .expect("new surface tokens section");
    let requested: Vec<_> = section
        .lines()
        .filter(|line| line.starts_with("| `"))
        .map(|line| {
            let mut cells = line.split('|').skip(1).map(str::trim);
            let name = cells.next().unwrap().trim_matches('`');
            let value = cells.next().unwrap();
            (name, value)
        })
        .collect();
    assert_eq!(requested.len(), 13, "review new surface token requests");
    for scheme in [Scheme::Light, Scheme::Dark] {
        for increase_contrast in [false, true] {
            for reduce_transparency in [false, true] {
                for reduce_motion in [false, true] {
                    let mut t = Tokens::new(
                        scheme,
                        Accessibility {
                            increase_contrast,
                            reduce_transparency,
                            reduce_motion,
                        },
                    );
                    let values = leaves(&t);
                    for (name, expected) in &requested {
                        let (_, value) = values
                            .iter()
                            .find(|(key, _)| key == name)
                            .unwrap_or_else(|| panic!("missing surface token {name}"));
                        assert_eq!(show(name, value), *expected, "{name}: {scheme:?}");
                        let before = t.clone();
                        assert!(
                            t.apply_patch([(*name, 0.)]).is_err(),
                            "surface tokens are not theme-patchable: {name}"
                        );
                        assert_eq!(t, before, "a rejected patch changes nothing");
                    }
                }
            }
        }
    }
}

#[test]
fn scope_traces_meet_contrast_on_the_specified_dark_viewer() {
    // colour.md and language.md: scope plots use dark-scheme tokens even in
    // light appearance. The data colours are not chrome or text on light panels.
    for increase_contrast in [false, true] {
        let c = Tokens::new(
            Scheme::Dark,
            Accessibility {
                increase_contrast,
                ..Default::default()
            },
        )
        .colors;
        for trace in [c.scope_red, c.scope_green, c.scope_blue] {
            assert!(contrast(trace, c.viewer) >= 3., "scope trace #{trace:06X}");
        }
    }
}

/// A channel's ink reads as text on a panel in both appearances (the Color
/// panel's channel values are caption-sized numbers).
#[test]
fn channel_inks_read_on_panels_in_both_appearances() {
    for scheme in [Scheme::Dark, Scheme::Light] {
        let c = Tokens::new(scheme, Default::default()).colors;
        for ink in [c.channel_red, c.channel_green, c.channel_blue] {
            assert!(
                contrast(ink, c.panel) >= 4.5,
                "{scheme:?} channel ink #{ink:06X} on #{:06X}: {}",
                c.panel,
                contrast(ink, c.panel)
            );
        }
    }
}
