//! The control kit: every GPUI control in the app is one of these recipes.
//!
//! A view owns a [`Motion<u64>`], steps it at the top of `render`, and builds
//! a [`Kit`] for the frame. Controls come back as elements the view attaches
//! its own `on_click` to. Rules the recipes hold for every surface:
//!
//! - Edges are hairline shadows (`Elevation`), never borders.
//! - The on state is the raised neutral surface or a neutral fill, never the accent.
//! - Hover is a spring wash that arrives fast and leaves slowly; press answers
//!   on pointer-down; a gliding selection keeps its velocity when retargeted.
//! - The cursor stays an arrow. Focus rings are neutral and keyboard-only.
use crate::{
    motion::{Motion, animate},
    symbol::{Weight, rasterize},
    text::TextField,
};
use gpui::{prelude::*, *};
use pm_design::{
    ControlMaterial, ControlStyleRegistry, Elevation, ResolvedControlStyle, Text, Tokens,
    UiComponentKind, UiComponentSpec, is_protected_command, is_protected_ui_target,
    look::{Host, Slot},
    motion::{Animated, Preset},
};
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};

/// Install the shared dismissal rules on a menu drawn inside a GPUI window.
pub fn dismiss_menu_on_press(
    element: Stateful<Div>,
    trigger: Option<Bounds<Pixels>>,
    other_triggers: Vec<Bounds<Pixels>>,
    close: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    use crate::menu_input::{Press, Response, press_response};

    element.on_mouse_down_out(move |event, window, cx| {
        let press = if trigger.is_some_and(|bounds| bounds.contains(&event.position)) {
            Press::Trigger
        } else if event.button == MouseButton::Left
            && other_triggers.iter().any(|bounds| bounds.contains(&event.position))
        {
            Press::OtherTrigger
        } else {
            Press::Outside
        };
        let response = press_response(press);
        if response == Response::DismissAndConsume {
            window.prevent_default();
            cx.stop_propagation();
        }
        close(window, cx);
    })
}

/// A token colour at an alpha.
pub fn ink(rgb: u32, alpha: f32) -> Rgba {
    rgba((rgb << 8) | (alpha.clamp(0., 1.) * 255.).round() as u32)
}
/// A value well's edge: a hairline inside it, and light along its top on a
/// dark panel, so it reads as set into the panel. All inside the well: a
/// panel is translucent, and an outer shadow would show through the fill.
/// The editor's wells are flat: the hairline alone.
pub fn well_edge(t: &Tokens) -> Vec<BoxShadow> {
    if t.aqua() && t.scheme == pm_design::Scheme::Light {
        return vec![shadow(ink(0x151525, 0.09), 0., 0., 0.75, true)];
    }
    if t.carbon() {
        return vec![shadow(ink(0xffffff, 0.04), 0., 0., 1., true)];
    }
    let line = |color: Rgba, y: f32, spread: f32| BoxShadow {
        color: color.into(),
        offset: point(px(0.), px(y)),
        blur_radius: px(0.),
        spread_radius: px(spread),
        inset: true,
    };
    let edge = line(ink(t.colors.text, t.translucency.hover / 2.), 0., t.metrics.border);
    if t.scheme == pm_design::Scheme::Dark {
        vec![line(ink(t.colors.text, t.translucency.hover / 2.), t.metrics.border, 0.), edge]
    } else {
        vec![edge]
    }
}
/// The groove between ruled rows: shade along a row's foot and light along
/// the next one's top, both inside the row, so nothing moves for them.
pub fn row_groove(t: &Tokens) -> Vec<BoxShadow> {
    let (light, shade) = if t.scheme == pm_design::Scheme::Dark { (0.045, 0.36) } else { (0.9, 0.08) };
    vec![
        shadow(ink(0xffffff, light), t.metrics.border, 0., 0., true),
        shadow(ink(0x000000, shade), -t.metrics.border, 0., 0., true),
    ]
}
/// The edge of a well a slider's bar fills: the editor's sliders have no line
/// round them, their fill alone parts them from the panel.
pub fn level_edge(t: &Tokens) -> Vec<BoxShadow> {
    if t.aqua() { vec![] } else { well_edge(t) }
}
/// The flat shade a control of its own stands on: a button, a pop-up, a track.
pub fn plate(t: &Tokens, more: f32) -> Rgba {
    match t.scheme {
        pm_design::Scheme::Light => ink(0x000000, 0.08 + more),
        pm_design::Scheme::Dark => ink(0xffffff, 0.1 + more),
    }
}
/// A value well's fill: the ink at the wash step, so every well (a field, a
/// pop-up, a colour, a menu trigger) is one value on a translucent panel as
/// on a solid one. An opaque `colors.field` nearly vanished on the panel's
/// composite.
pub fn well_fill(t: &Tokens) -> Rgba {
    if t.aqua() { rgb(t.colors.field) } else { ink(t.colors.text, t.translucency.hover) }
}

/// The fill of a value you drag, step or pick (a number, a menu, a colour): the
/// editor's stand up from the panel as small keys, lit from above. A field
/// that is only typed in (Search) keeps `well_fill` and is set into it.
pub fn value_fill(t: &Tokens) -> Background {
    let (top, foot) = match (t.aqua(), t.scheme) {
        (false, _) => return well_fill(t).into(),
        (true, pm_design::Scheme::Light) => (0xffffff, 0xfafafb),
        (true, pm_design::Scheme::Dark) => (0x2b2826, 0x252220),
    };
    linear_gradient(180., linear_color_stop(rgb(top), 0.), linear_color_stop(rgb(foot), 1.))
}
/// Its edge: a hairline round it, light along its top on the dark panel, and
/// the short shadow it casts.
pub fn value_edge(t: &Tokens) -> Vec<BoxShadow> {
    if !t.aqua() {
        return well_edge(t);
    }
    if t.carbon() {
        return vec![
            shadow(ink(0xffffff, 0.07), 1., 0., 0., true),
            shadow(ink(0x000000, 0.5), 0., 0., 0.5, false),
            shadow(ink(0x000000, 0.3), 1., 2., 0., false),
        ];
    }
    vec![
        shadow(ink(0x1a1a22, 0.13), 0., 0., 0.5, false),
        shadow(ink(0x1a1a22, 0.1), 0.5, 1.5, 0., false),
        shadow(ink(0x1a1a22, 0.05), 1.5, 4., -1., false),
    ]
}

/// The edge of a control that stands on a panel (a button, a chosen segment). The editor's controls are flat: one even hairline, no light or drop.
pub fn control_edge(t: &Tokens) -> Vec<BoxShadow> {
    if t.carbon() {
        vec![shadow(ink(0xffffff, 0.04), 0., 0., 1., true)]
    } else if t.aqua() {
        vec![shadow(ink(0x1a1a22, 0.15), 0., 0., 0.75, false)]
    } else {
        shadows(t, Elevation::Raised)
    }
}

pub fn selection(t: &Tokens, base: u32) -> Background {
    if t.aqua() && base == 0xd2dff0 {
        return linear_gradient(180., linear_color_stop(rgb(0xdbe6f4), 0.),
            linear_color_stop(rgb(0xcfddef), 1.));
    }
    rgb(base).into()
}
pub fn selection_edges(t: &Tokens) -> Vec<BoxShadow> {
    if t.carbon() {
        return row_edges(true);
    }
    vec![
        shadow(ink(0xf4f9ff, 0.8), 1., 0., 0., true),
        shadow(ink(0x11244c, 0.1), -1., 0., 0., true),
    ]
}

/// The hairline under a row: opposing light and shade on the dark panel, one
/// cool line on the light one.
pub fn row_line(t: &Tokens) -> Vec<BoxShadow> {
    if t.carbon() {
        row_edges(false)
    } else {
        vec![
            shadow(ink(0xffffff, 1.), 1., 0., 0., true),
            shadow(ink(0x111116, 0.075), -1., 0., 0., true),
        ]
    }
}

/// One faint line at a list row's foot, or over a footer (`top`): the row lies
/// flush on its panel, with no light, shade or band of its own.
pub fn row_rule(t: &Tokens, top: bool) -> Vec<BoxShadow> {
    let line = if t.carbon() { ink(0xffffff, 0.045) } else { ink(0x111116, 0.06) };
    vec![shadow(line, if top { 1. } else { -1. }, 0., 0., true)]
}

/// Opposing one-pixel edges separate adjacent rows without affecting hit bounds.
pub fn row_edges(selected: bool) -> Vec<BoxShadow> {
    let (light, dark) = if selected {
        (ink(0xffffff, 0.055), ink(0, 0.33))
    } else {
        (ink(0xffffff, 0.035), ink(0, 0.33))
    };
    vec![shadow(light, 1., 0., 0., true), shadow(dark, -1., 0., 0., true)]
}

/// The edge of the well that is being typed in.
pub fn editing_edge(t: &Tokens) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: ink(t.colors.focus, 1.).into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(t.metrics.border),
        inset: true,
    }]
}
/// A selection box: the opposite of the app's ground (white on dark, black on
/// light), with a hairline of that ground around it so it reads on anything.
pub fn selection_box(window: &mut Window, area: Bounds<Pixels>, t: &Tokens) {
    let line = |area: Bounds<Pixels>, color| PaintQuad::new(area).border_widths(1f32).border_color(color);
    window.paint_quad(line(area.dilate(px(1.)), ink(t.colors.floating, 0.7)));
    window.paint_quad(line(area, rgb(t.colors.text)).background(ink(t.colors.text, 0.06)));
}
/// A stable key for a control's animated state.
pub fn key(name: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish()
}
/// One GPUI shadow, straight above or below what casts it.
pub(crate) fn shadow(color: Rgba, y: f32, blur: f32, spread: f32, inset: bool) -> BoxShadow {
    BoxShadow {
        color: color.into(),
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
        inset,
    }
}
/// The large draft surface has a lighter rim than a numeric field.
pub fn composer_edge(t: &Tokens) -> Vec<BoxShadow> {
    if t.carbon() {
        return vec![shadow(rgb(0x292624), 0., 0., 1., true)];
    }
    if t.aqua() {
        return vec![shadow(rgb(0xdadadf), 0., 0., 1., true)];
    }
    let (shade, rim, highlight) = (ink(0x302720, 0.125), ink(0x372e24, 0.102), 0.72);
    vec![
        shadow(shade, 1., 2., 0., true),
        shadow(rim, 0., 0., 1., true),
        shadow(ink(0xffffff, highlight), 1., 0., 0., false),
    ]
}

/// The GPUI shadows of an elevation.
pub fn shadows(t: &Tokens, elevation: Elevation) -> Vec<BoxShadow> {
    t.elevation(elevation)
        .into_iter()
        .map(|s| shadow(ink(s.color, s.alpha), s.y, s.blur, s.spread, s.inset))
        .collect()
}
/// Token recipes as style calls.
pub trait Recipes: Styled + Sized {
    /// A role of the type scale: size, weight, tracking, leading, figures.
    fn text_role(self, t: &Tokens, role: Text) -> Self {
        let s = t.text(role);
        let mut me = self
            .text_size(px(s.size))
            .font_weight(FontWeight(s.weight))
            .line_height(px((s.size * s.leading).round()));
        if s.tracking != 0. {
            me = me.letter_spacing(px(s.tracking));
        }
        if s.tabular {
            me = me.font_features(even_digits());
        }
        me
    }
    fn elevated(self, t: &Tokens, elevation: Elevation) -> Self {
        self.shadow(shadows(t, elevation))
    }
    /// A value well: its fill, its edge and its corner. `inner_radius` for a
    /// `field`-high one, `control_radius` for a `control`-high one.
    fn well(self, t: &Tokens, radius: f32) -> Self {
        self.bg(well_fill(t)).shadow(well_edge(t)).rounded(px(radius))
    }
    /// A value's own well (`value_fill`): raised in the editor.
    fn value_well(self, t: &Tokens, radius: f32) -> Self {
        self.bg(value_fill(t)).shadow(value_edge(t)).rounded(px(radius))
    }
    /// A corner of the radius scale; `lg` and larger surfaces are continuous.
    fn corner(self, t: &Tokens, radius: f32) -> Self {
        let me = self.rounded(px(radius));
        if radius >= t.radius.lg {
            me.rounded_smoothing(t.radius.smoothing)
        } else {
            me
        }
    }
}
impl<T: Styled> Recipes for T {}

/// A push button drawn by a view that has no [`Kit`]: its words in a well a
/// step deeper under the pointer. Off, it is muted and answers nothing.
pub fn well_button(
    t: &Tokens,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on: bool,
) -> Stateful<Div> {
    let (m, label) = (&t.metrics, label.into());
    let over = ink(t.colors.text, t.translucency.selected);
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .flex_none()
        .h(px(m.control))
        .px(px(m.inset))
        .flex()
        .items_center()
        .justify_center()
        .well(t, m.control_radius)
        .when(on, |d| d.hover_style(move |s| s.bg(over)))
        .text_size(px(t.typography.reading))
        .text_color(rgb(if on { t.colors.text } else { t.colors.muted }))
        .child(label)
}
/// The filled part of a `level`'s well, on its own: a flat bar in the well,
/// out to its corners where the well has no line, else a hair in from it. The value is written over it.
pub fn level_bar(t: &Tokens, fraction: f32) -> Div {
    let fraction = fraction.clamp(0., 1.);
    let lip = if t.aqua() { 0. } else { t.metrics.border };
    let radius = px(t.radius.nested(t.metrics.inner_radius, lip));
    let bar = div().h_full().w(relative(fraction)).rounded_l(radius)
        .rounded_r(if fraction > 0.97 { radius } else { px(t.radius.xs / 2.) });
    let bar = if fraction == 0. {
        bar
    } else if !t.aqua() || t.accessibility.increase_contrast {
        bar.bg(ink(t.colors.text, t.translucency.selected))
    } else {
        // A neutral grey, never the accent: a step up from the well in the
        // dark look and down from it in the light one, so the look's text
        // reads on the bar as on the empty well.
        bar.bg(rgb(if t.scheme == pm_design::Scheme::Dark { 0x403c39 } else { 0xe6e6ea }))
    };
    div().absolute().top(px(lip)).bottom(px(lip)).left(px(lip)).right(px(lip)).child(bar)
}
/// A value between a least and a most, in its (`relative`) well: the well is
/// filled from its start to `fraction` of its width, with `text` over it. What
/// a panel draws in place of a slider's track and knob.
pub fn level(
    t: &Tokens,
    well: Stateful<Div>,
    fraction: f32,
    text: impl Into<SharedString>,
) -> Stateful<Div> {
    well.child(level_bar(t, fraction))
    .child(
        div()
            .relative()
            .flex_1()
            .min_w(px(0.))
            .truncate()
            .font_features(tabular())
            .child(text.into()),
    )
}
/// A search field's well with nothing in it yet: the magnifier and the field
/// go in it, in that order.
pub fn search_well(t: &Tokens) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(t.space.sm))
        .h(px(t.metrics.control))
        .px(px(t.space.md))
        .well(t, if t.aqua() { t.metrics.inner_radius } else { t.metrics.control_radius })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    /// The view's one accent action.
    Primary,
    /// The raised neutral push button.
    Neutral,
    /// Text or icon with a hover fill only.
    Quiet,
    /// A neutral button whose label is `danger`.
    Destructive,
}
/// The measures of a push button.
#[derive(Clone, Copy, Debug)]
pub struct ButtonSize {
    pub height: f32,
    pub radius: f32,
    /// Room at each end of its content.
    pub padding: f32,
    pub text: f32,
    pub weight: f32,
    /// On a flat plate (`plate`), as a sheet's buttons are, not raised.
    pub flat: bool,
}
impl ButtonSize {
    /// The size buttons have unless a surface asks for another.
    pub fn regular(t: &Tokens, kind: Button) -> Self {
        let height = t.metrics.control;
        Self {
            height,
            radius: if t.aqua() { height / 2. } else { t.metrics.control_radius },
            padding: if kind == Button::Quiet { t.space.md } else { t.space.lg },
            text: t.typography.label,
            weight: t.typography.medium_weight,
            flat: false,
        }
    }
}
/// One segment of [`Kit::choices`].
pub struct Choice {
    pub label: SharedString,
    /// Drawn in place of the label, which is then its tooltip.
    pub symbol: Option<String>,
    pub tip: Option<SharedString>,
    pub on: bool,
    /// Its width; segments that share the well equally have none.
    pub width: Option<f32>,
}
/// Room between the well of [`Kit::choices`] and its segments, and between
/// one segment and the next.
pub fn choice_gap(t: &Tokens) -> f32 {
    t.metrics.control_radius - t.metrics.inner_radius
}
/// How wide `text` stands on one line in the interface's font, rounded up;
/// `tabular` digits are all as wide as each other.
#[cfg(not(target_os = "macos"))]
pub(crate) fn text_width(system: &WindowTextSystem, text: &str, size: f32, weight: f32, tabular: bool) -> f32 {
    if text.is_empty() {
        return 0.;
    }
    let text: SharedString = text.replace('\n', " ").into();
    let run = text_style(weight, tabular).to_run(text.len());
    f32::from(system.shape_line(text, px(size), &[run]).width).ceil() + 1.
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn text_style(weight: f32, tabular: bool) -> TextStyle {
    TextStyle {
        font_family: pm_design::TEXT_FONT.into(),
        font_weight: FontWeight(weight),
        font_features: if tabular { even_digits() } else { FontFeatures::default() },
        ..Default::default()
    }
}
pub(crate) fn even_digits() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}
/// Reports a control (by key) hovered or left.
type Hover = Rc<dyn Fn(u64, bool, [Preset; 2], &mut App)>;
/// A slider's knob, across.
pub const SLIDER_KNOB: f32 = 14.;
/// A panel's own switch, wide and high.
pub const CONTROL_SWITCH: (f32, f32) = (54., 24.);
const WASH: [Preset; 2] = [Preset::HoverIn, Preset::HoverOut];

/// `d` with the style's border, no thinner than `least`, drawn by `side`
/// (the whole edge or one of them), and its opacity.
pub(crate) fn framed<E: Styled>(
    mut d: E,
    resolved: &ResolvedControlStyle,
    least: f32,
    side: impl FnOnce(E, Pixels) -> E,
) -> E {
    if let Some((width, color)) = resolved.border(least) {
        d = side(d, px(width));
        if let Some(color) = color {
            d = d.border_color(rgb(color));
        }
    }
    if resolved.opacity < 1.0 {
        d = d.opacity(resolved.opacity);
    }
    d
}

/// Shared tint for GPUI elements and the painted rim of an embedded native page.
pub(crate) fn material_fill(style: &ResolvedControlStyle) -> Option<Rgba> {
    let fill = if style.disabled { style.disabled_fill.or(style.fill) } else { style.fill };
    if style.material.is_glass() && !style.reduce_transparency {
        let tint = style.glass_tint.or(fill);
        let alpha = style.glass_opacity.unwrap_or(if tint.is_some() { 0.35 } else { 0.12 });
        Some(ink(tint.unwrap_or(0xffffff), alpha))
    } else if style.material == ControlMaterial::Transparent {
        Some(ink(0, 0.))
    } else {
        fill.map(rgb)
    }
}

/// GPUI paints the backdrop in the same clipped Metal pass as the content.
/// Inset highlights leave layout, elevation and hit testing unchanged.
pub fn apply_material<E: Styled>(mut d: E, style: &ResolvedControlStyle) -> E {
    if let Some(fill) = material_fill(style) {
        d = d.bg(fill);
    }
    if style.material.is_glass() && !style.reduce_transparency {
        d = d.backdrop_blur(px(12.));
        if style.shadow != Some(false) {
            let edge = |y, color| BoxShadow {
                color,
                offset: point(px(0.), px(y)),
                blur_radius: px(1.),
                spread_radius: px(0.),
                inset: true,
            };
            d.style().box_shadow.get_or_insert_default().extend([
                edge(1., ink(0xffffff, 0.36).into()),
                edge(-1., ink(0, 0.16).into()),
            ]);
        }
    }
    d
}

pub(crate) fn component_material(style: &mut ResolvedControlStyle, kind: UiComponentKind, t: &Tokens) {
    if kind == UiComponentKind::Glass {
        style.default_material(ControlMaterial::LiquidGlass, t);
        let x = *style.padding_x.get_or_insert(t.space.sm);
        let y = *style.padding_y.get_or_insert(t.space.xs);
        if !style.explicit_radius {
            style.radius = t.radius.around(t.metrics.control_radius, x.min(y));
        }
    }
}

/// The surface a style gives `d`: corner, ground, text colour, border,
/// opacity and whether its shadow goes. Untouched when nothing styles it.
pub fn apply_resolved_surface<E: Styled>(mut d: E, resolved: &ResolvedControlStyle) -> E {
    if !resolved.has_override {
        return d;
    }
    d = framed(d, resolved, 0., E::border).rounded(px(resolved.radius));
    d = apply_material(d, resolved);
    if let Some(text) = resolved.text_color {
        d = d.text_color(rgb(text));
    }
    if resolved.shadow == Some(false) {
        d = d.shadow_none();
    }
    d
}

/// Applies resolved control style properties (`radius`, `fill`, `textColor`,
/// `border`, `height`, `padding`, `gap`, `opacity`, `shadow: false`) to a GPUI
/// `Styled` element when `resolved.has_override` is `true`.
pub fn apply_resolved_box<E: Styled>(d: E, resolved: &ResolvedControlStyle) -> E {
    if !resolved.has_override {
        return d;
    }
    let mut d = apply_resolved_surface(d, resolved);
    if resolved.hidden {
        d = d.hidden();
    }
    if resolved.disabled {
        if let Some(text) = resolved.muted_text_color {
            d = d.text_color(rgb(text));
        }
    }
    if let Some(h_val) = resolved.height {
        d = d.h(px(h_val));
    }
    if let Some(px_val) = resolved.padding_x {
        d = d.px(px(px_val));
    }
    if let Some(py_val) = resolved.padding_y {
        d = d.py(px(py_val));
    }
    if let Some(g) = resolved.gap {
        d = d.gap(px(g));
    }
    if let Some(fs) = resolved.font_size {
        d = d.text_size(px(fs));
    }
    if let Some(fw) = resolved.font_weight {
        d = d.font_weight(FontWeight(fw));
    }
    d
}

/// Applies [`apply_resolved_box`] plus pointer-state (`hoverFill`, `activeFill`)
/// styles onto a `Stateful<Div>` when `resolved.has_override` is `true`.
pub fn apply_resolved_interactive(
    mut d: Stateful<Div>,
    resolved: &ResolvedControlStyle,
) -> Stateful<Div> {
    if !resolved.has_override {
        return d;
    }
    d = apply_resolved_box(d, resolved);
    if !resolved.disabled {
        if let Some(hover) = resolved.hover_fill {
            d = d.hover_style(move |s| s.bg(rgb(hover)));
        }
        if let Some(active) = resolved.active_fill {
            d = d.active_style(move |s| s.bg(rgb(active)));
        }
    }
    d
}

/// What stands before a row's label.
pub enum RowMark<'a> {
    Symbol(&'a str),
    Person(&'a crate::avatar::Avatar),
}
impl<'a> From<&'a str> for RowMark<'a> {
    fn from(symbol: &'a str) -> Self {
        Self::Symbol(symbol)
    }
}
impl<'a> From<&'a crate::avatar::Avatar> for RowMark<'a> {
    fn from(avatar: &'a crate::avatar::Avatar) -> Self {
        Self::Person(avatar)
    }
}

/// One frame's control builder over a view's tokens and motion. Its controls
/// draw no focus ring: a ring after a click read as a glitch. Fields keep
/// their caret.
pub struct Kit {
    pub t: Tokens,
    pub controls: ControlStyleRegistry,
    scale: f32,
    washes: HashMap<u64, f32>,
    values: Rc<RefCell<HashMap<u64, Animated<1>>>>,
    hover: Hover,
    pressed: Option<Option<u64>>,
}
impl Kit {
    /// `motion` reaches the view's own [`Motion`]; hovers update it and
    /// repaint the view.
    pub fn new<V: 'static>(
        t: &Tokens,
        motion: &Motion<u64>,
        access: fn(&mut V) -> &mut Motion<u64>,
        window: &Window,
        cx: &mut Context<V>,
    ) -> Self {
        let (weak, tokens) = (cx.entity().downgrade(), t.clone());
        Self {
            t: t.clone(),
            controls: ControlStyleRegistry::default(),
            scale: window.scale_factor(),
            washes: motion.washes(),
            values: motion.values.clone(),
            pressed: None,
            hover: Rc::new(move |key, hovered, springs, cx| {
                let _ = weak.update(cx, |view, cx| {
                    access(view).hovers.hover_on(key, hovered, springs, &tokens);
                    cx.notify();
                });
            }),
        }
    }
    /// For a view that follows the press itself: the control (by key) that is
    /// pressed with the pointer still on it. A kit that isn't told leaves the
    /// pressed look to GPUI, which keeps it on when the pointer slides off.
    pub fn with_press(mut self, pressed: Option<u64>) -> Self {
        self.pressed = Some(pressed);
        self
    }
    fn is_pressed(&self, key: u64) -> bool {
        self.pressed.flatten() == Some(key)
    }
    /// `style` on `d` while the control `key` is pressed.
    fn active(
        &self,
        mut d: Stateful<Div>,
        key: u64,
        style: impl FnOnce(StyleRefinement) -> StyleRefinement,
    ) -> Stateful<Div> {
        match self.pressed {
            None => d.active_style(style),
            Some(pressed) => {
                if pressed == Some(key) {
                    let pressed = style(StyleRefinement::default());
                    d.style().refine(&pressed);
                }
                d
            }
        }
    }
    /// How much stronger a mark (a check, a switch, a slider's bar) is drawn
    /// under the pointer and while pressed, as `text` ink.
    fn lift(&self, key: u64) -> f32 {
        self.t.translucency.hover * self.hovered(key)
            + if self.is_pressed(key) { self.t.translucency.pressed } else { 0. }
    }
    /// The keyboard's ring round a control with corner `radius`, `off` it:
    /// neutral, and concentric with it.
    pub fn focus_ring(&self, radius: f32, off: f32) -> Div {
        div()
            .absolute()
            .inset(px(-off))
            .rounded(px(radius + off))
            .border(px(1.5))
            .border_color(ink(self.t.colors.focus, 0.7))
    }
    /// Attaches a [`ControlStyleRegistry`] override set for this frame.
    pub fn with_controls(mut self, controls: &ControlStyleRegistry) -> Self {
        self.controls = controls.clone();
        self
    }
    /// Resolves `(class, surface, id)` against the attached [`ControlStyleRegistry`].
    pub fn resolve(&self, class: &str, surface: &str, id: &str) -> ResolvedControlStyle {
        self.controls.resolve(&self.t, class, surface, id)
    }
    /// `resolved` under the style of a second `class` the control answers to.
    fn also_class(&self, mut resolved: ResolvedControlStyle, class: &str) -> ResolvedControlStyle {
        if let Some(style) = self.controls.classes.get(class) {
            resolved.overlay(style, &self.t);
        }
        resolved
    }
    fn has_control_match(&self, id: &str) -> bool {
        if id.is_empty() {
            return false;
        }
        if self.controls.controls.contains_key(id) {
            return true;
        }
        self.controls.controls.keys().any(|pattern| {
            pattern
                .strip_suffix('*')
                .is_some_and(|prefix| id.starts_with(prefix))
        })
    }
    fn resolve_control(
        &self,
        class: &str,
        surface: &str,
        kit_id: &str,
        element_id: &str,
    ) -> ResolvedControlStyle {
        if is_protected_ui_target(element_id).is_some() {
            return ResolvedControlStyle::unmodified(&self.t);
        }
        let kit = self.resolve(class, surface, kit_id);
        if !self.has_control_match(element_id) {
            return kit;
        }
        let mut own = self.resolve(class, surface, element_id);
        own.explicit_radius |= kit.explicit_radius;
        own
    }
    fn resolve_menu(&self) -> ResolvedControlStyle {
        let mut resolved = self.resolve("menu", "popover", "kit.menu");
        if let Some(menu) = self.controls.surfaces.get("menu") {
            resolved.overlay(menu, &self.t);
        }
        resolved.with_stock_radius(self.t.radius.lg)
    }
    /// A tooltip builder sharing this kit's control overrides.
    pub fn tooltip(
        &self,
        text: impl Into<SharedString>,
    ) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
        tooltip_with_controls(&self.t, &self.controls, text)
    }
    /// An SF Symbol at one of the context sizes (`metrics.symbol_*`).
    pub fn symbol(&self, name: &str, points: f32, weight: Weight, color: u32) -> AnyElement {
        match rasterize(name, points, weight, color, self.scale) {
            Some(image) => img(ImageSource::Render(image))
                .flex_none()
                .size(px(points))
                .into_any_element(),
            None => div().flex_none().size(px(points)).into_any_element(),
        }
    }
    /// The hover wash and pressed fill of a control with corner `radius`.
    pub fn wash(&self, d: Stateful<Div>, key: u64, radius: f32) -> Stateful<Div> {
        let amount = self.washes.get(&key).copied().unwrap_or(0.);
        let (text, tr, hover) = (self.t.colors.text, self.t.translucency, self.hover.clone());
        d.relative()
            .when(amount > 0.004, |d| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(radius))
                        .bg(ink(text, tr.hover * amount)),
                )
            })
            .on_hover(move |hovered, _, cx| hover(key, *hovered, WASH, cx))
    }
    /// How far the hover on `key` has come: 0 at rest, 1 under the pointer,
    /// on the wash's springs (fast in, slow out).
    pub fn hovered(&self, key: u64) -> f32 {
        self.washes.get(&key).copied().unwrap_or(0.)
    }
    /// Follows the pointer over `d` for `hovered`, drawing nothing itself.
    pub fn track_hover(&self, d: Stateful<Div>, key: u64) -> Stateful<Div> {
        let hover = self.hover.clone();
        d.on_hover(move |hovered, _, cx| hover(key, *hovered, WASH, cx))
    }
    /// [`Self::track_hover`] for a tab: its close button is there at once.
    pub fn track_tab(&self, d: Stateful<Div>, key: u64) -> Stateful<Div> {
        let hover = self.hover.clone();
        d.on_hover(move |hovered, _, cx| hover(key, *hovered, [Preset::TabIn, Preset::TabOut], cx))
    }
    /// A neutral action toast. The owner places it at the window's bottom
    /// centre and attaches its Undo listener and hover lifetime handling.
    /// No focus handle is requested by this recipe.
    pub fn action_toast(
        &self,
        message: impl Into<SharedString>,
        undo: Stateful<Div>,
    ) -> Stateful<Div> {
        self.message_toast("action-toast", message).child(undo)
    }

    /// A non-focusing message using the same surface as an action toast.
    pub fn message_toast(
        &self,
        id: &'static str,
        message: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let t = &self.t;
        let message = message.into();
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(t.space.lg))
            .px(px(t.space.xl))
            .py(px(t.space.md))
            .bg(rgb(t.colors.floating))
            .text_color(rgb(t.colors.text))
            .text_role(t, Text::Label)
            .corner(t, t.radius.xl)
            .elevated(t, Elevation::Menu)
            .aria_label(message.clone())
            .child(message)
    }

    /// A push button: 28 pt, label in the medium weight, an optional leading
    /// symbol and trailing chevron (a pop-up).
    pub fn button(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        kind: Button,
        lead: Option<&str>,
        trail: Option<&str>,
    ) -> Stateful<Div> {
        let id = id.into();
        let kind_id = match kind {
            Button::Primary => "kit.primaryButton",
            Button::Neutral => "kit.button",
            Button::Quiet => "kit.quietButton",
            Button::Destructive => "kit.destructiveButton",
        };
        let mut resolved = self.resolve_control("button", "panel", "kit.button", id.as_ref());
        if kind != Button::Neutral
            && !self.has_control_match(id.as_ref())
            && self.has_control_match(kind_id)
        {
            resolved = self.resolve_control("button", "panel", kind_id, id.as_ref());
        }
        self.button_with_resolved(id, label, kind, lead, trail, &resolved)
    }

    fn button_with_resolved(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        kind: Button,
        lead: Option<&str>,
        trail: Option<&str>,
        resolved: &ResolvedControlStyle,
    ) -> Stateful<Div> {
        let (t, label) = (&self.t, label.into());
        let (c, m) = (&t.colors, &t.metrics);
        let fg = resolved.text().unwrap_or(Self::button_ink(t, kind));
        let content = lead
            .map(|s| self.symbol(s, m.symbol_inline, Weight::Medium, fg))
            .into_iter()
            .chain([label.clone().into_any_element()])
            .chain(trail.map(|s| {
                self.symbol(
                    s,
                    m.symbol_inline - 2.,
                    Weight::Medium,
                    resolved.muted_text_color.unwrap_or(c.muted),
                )
            }))
            .collect();
        self.push_button(id, label, kind, ButtonSize::regular(t, kind), content, resolved)
    }
    /// The ink of a button's words.
    pub fn button_ink(t: &Tokens, kind: Button) -> u32 {
        match kind {
            // The editor's accent takes white; `selected_text` is for rows.
            Button::Primary if t.aqua() => 0xffffff,
            Button::Primary => t.colors.selected_text,
            Button::Neutral => t.colors.text,
            Button::Quiet => t.colors.secondary,
            Button::Destructive => t.colors.danger,
        }
    }
    /// A push button of any `size` around `content`; `label` names it.
    pub fn push_button(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        kind: Button,
        size: ButtonSize,
        content: Vec<AnyElement>,
        resolved: &ResolvedControlStyle,
    ) -> Stateful<Div> {
        let (t, id) = (&self.t, id.into());
        let c = &t.colors;
        let k = key(&id);
        let fg = resolved.text().unwrap_or(Self::button_ink(t, kind));
        let pressed = t.translucency.pressed;
        let d = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(t.space.xs))
            .h(px(size.height))
            .px(px(size.padding))
            .rounded(px(size.radius))
            .text_role(t, Text::Label)
            .text_size(px(size.text))
            .font_weight(FontWeight(size.weight))
            .text_color(rgb(fg))
            .role(Role::Button)
            .aria_label(label.into())
            .children(content);
        let d = match kind {
            Button::Primary => {
                let edge = pm_design::mix(c.accent, 0x000000, 0.28);
                d.bg(rgb(c.accent))
                    .shadow(vec![
                        shadow(ink(0xffffff, 0.24), 0.5, 0., 0., true),
                        shadow(ink(edge, 0.9), 0., 0., 0.5, false),
                        shadow(ink(edge, 0.35), 1., 2., 0., false),
                    ])
                    .when(t.aqua() || size.flat, |d| d.shadow_none())
            }
            Button::Neutral | Button::Destructive if size.flat => d.bg(plate(t, 0.)),
            Button::Neutral | Button::Destructive => {
                d.bg(rgb(c.raised)).shadow(control_edge(t))
            }
            Button::Quiet => d,
        };
        let d = apply_resolved_interactive(d, resolved);
        let active = resolved.active_fill.map(rgb).unwrap_or(match kind {
            Button::Primary => rgb(pm_design::mix(c.accent, 0x000000, 0.12)),
            Button::Neutral | Button::Destructive if size.flat => plate(t, pressed),
            Button::Neutral | Button::Destructive => rgb(pm_design::mix(c.raised, c.text, pressed)),
            Button::Quiet => ink(c.text, pressed),
        });
        let d = self.active(d, k, |s| s.bg(active));
        if resolved.hover_fill.is_some() { d } else { self.wash(d, k, resolved.radius_or(size.radius)) }
    }
    /// A few exclusive choices on one track, `height` high with corners of
    /// `radius`: the chosen one is a step of its own, concentric inside it, and
    /// the step glides to the next choice. With widths
    /// of their own the segments stand side by side; without, they share the
    /// room the well is given.
    pub fn choices(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        options: &[Choice],
        chosen: Option<usize>,
        (height, radius): (f32, f32),
        resolved: &ResolvedControlStyle,
    ) -> Stateful<Div> {
        let (t, id) = (&self.t, id.into());
        let (c, m) = (&t.colors, &t.metrics);
        let pad = choice_gap(t);
        let radius = resolved.radius_or(radius);
        let inner = t.radius.nested(radius, pad);
        let n = options.len().max(1) as f32;
        // The chosen step is held by a hairline: a shade darker in the
        // editor, lit on every other light ground.
        let lit = !t.aqua() && t.scheme == pm_design::Scheme::Light;
        let (step_fill, step_line) = if lit {
            (ink(0xffffff, 0.5), 0.2)
        } else {
            (ink(c.text, t.translucency.selected), t.translucency.selected)
        };
        let widths: Option<Vec<f32>> = options.iter().map(|o| o.width).collect();
        // Where the brighter step is: it glides from choice to choice.
        let step = chosen.filter(|i| *i < options.len()).map(|i| {
            let lit = div()
                .h_full()
                .rounded(px(inner))
                .bg(resolved.selected_fill.map_or(step_fill, rgb))
                .shadow(vec![shadow(ink(c.text, step_line), 0., 0., t.metrics.border / 2., true)]);
            let glide = |part: &str, to: f32| {
                self.animate(key(&format!("{id}.{part}")), to, Some(Preset::Layout))
            };
            match &widths {
                Some(w) => {
                    let x = pad + w[..i].iter().map(|w| w + pad).sum::<f32>();
                    lit.absolute().top(px(pad)).bottom(px(pad)).h_auto()
                        .left(px(glide("x", x)))
                        .w(px(glide("w", w[i])))
                        .into_any_element()
                }
                // The track reaches one gap past the last segment, so each
                // takes the same share of it.
                None => div()
                    .absolute()
                    .top(px(pad)).bottom(px(pad)).left(px(pad)).right(px(0.))
                    .child(
                        div()
                            .absolute()
                            .h_full()
                            .left(relative(glide("at", i as f32) / n))
                            .w(relative(1. / n))
                            .pr(px(pad))
                            .child(lit),
                    )
                    .into_any_element(),
            }
        });
        let d = div()
            .id(id.clone())
            .role(Role::RadioGroup)
            .aria_label(label.into())
            .relative()
            .h(px(height))
            .p(px(pad))
            .gap(px(pad))
            .flex()
            .text_role(t, Text::Body)
            .rounded(px(radius))
            .bg(plate(t, 0.));
        apply_resolved_box(d, &resolved.clone().with_stock_radius(radius))
            .children(step)
            .children(options.iter().enumerate().map(|(i, option)| {
                let selected = chosen == Some(i);
                let id: SharedString = format!("{id}.{i}").into();
                let k = key(&id);
                let fg = if !option.on {
                    c.faint
                } else if selected {
                    resolved.selected_text().unwrap_or(c.text)
                } else {
                    resolved.text().unwrap_or(c.text)
                };
                let tip = option.tip.clone().or(option.symbol.is_some().then(|| option.label.clone()));
                let d = div()
                    .id(id)
                    .role(Role::RadioButton)
                    .aria_label(option.label.clone())
                    .aria_toggled(if selected { Toggled::True } else { Toggled::False })
                    .aria_position_in_set(i + 1)
                    .aria_size_of_set(options.len())
                    .aria_disabled(!option.on)
                    .h_full()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(inner))
                    .text_color(rgb(fg))
                    .map(|d| match option.width {
                        Some(w) => d.flex_none().w(px(w)),
                        None => d.flex_1(),
                    })
                    .when_some(tip.filter(|tip| option.symbol.is_some() || *tip != option.label), |d, tip| {
                        d.tooltip(self.tooltip(tip))
                    })
                    .child(match &option.symbol {
                        Some(name) => self.symbol(name, m.symbol_panel, Weight::Regular, fg),
                        None => div()
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .text_fade(px(12.))
                            .child(option.label.clone())
                            .into_any_element(),
                    });
                if !option.on {
                    return d;
                }
                let d = self.active(d, k, |s| s.bg(ink(c.text, t.translucency.pressed)));
                if selected { self.track_hover(d.relative(), k) } else { self.wash(d, k, inner) }
            }))
            .child(self.settle())
    }
    /// A square icon button; `selected` is the raised neutral on state.
    pub fn icon_button(
        &self,
        id: impl Into<SharedString>,
        symbol: &str,
        label: impl Into<SharedString>,
        selected: bool,
    ) -> Stateful<Div> {
        self.icon_button_tinted(id, symbol, label, selected, None)
    }
    /// Destructive actions share the icon-button recipe, with danger ink on hover.
    pub fn destructive_icon_button(
        &self,
        id: impl Into<SharedString>,
        symbol: &str,
        label: impl Into<SharedString>,
    ) -> Stateful<Div> {
        self.icon_button_tinted(id, symbol, label, false, Some(self.t.colors.danger))
    }
    fn icon_button_tinted(
        &self,
        id: impl Into<SharedString>,
        symbol: &str,
        label: impl Into<SharedString>,
        selected: bool,
        hover_ink: Option<u32>,
    ) -> Stateful<Div> {
        let id = id.into();
        let resolved = self.resolve_control("iconButton", "panel", "kit.iconButton", id.as_ref());
        self.icon_button_with_resolved(id, symbol, label, None, selected, hover_ink, &resolved)
    }
    #[allow(clippy::too_many_arguments)]
    fn icon_button_with_resolved(
        &self,
        id: impl Into<SharedString>,
        symbol: &str,
        label: impl Into<SharedString>,
        tooltip_text: Option<SharedString>,
        selected: bool,
        hover_ink: Option<u32>,
        resolved: &ResolvedControlStyle,
    ) -> Stateful<Div> {
        let (t, id, label) = (&self.t, id.into(), label.into());
        let (c, m) = (&t.colors, &t.metrics);
        let k = key(&id);
        let (text, pressed) = (c.text, t.translucency.pressed);
        let sym_color = if selected {
            resolved.selected_text().unwrap_or(c.text)
        } else if self.hovered(k) > 0.01 {
            hover_ink.or(resolved.text_color).unwrap_or(c.secondary)
        } else {
            resolved.quiet_text().unwrap_or(c.secondary)
        };
        let tip = tooltip_text.unwrap_or_else(|| label.clone());
        let d = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(m.control))
            .rounded(px(m.control_radius))
            .role(Role::Button)
            .aria_label(label)
            .aria_selected(selected)
            .tooltip(self.tooltip(tip))
            .child(self.symbol(symbol, m.symbol_panel, Weight::Regular, sym_color))
            .when(selected, |d| {
                d.bg(rgb(c.raised)).shadow(control_edge(t))
            })
            .map(|d| {
                if selected { d } else { self.active(d, k, |s| s.bg(ink(text, pressed))) }
            });
        let d = apply_resolved_interactive(d, &resolved.clone().when_selected(selected));
        if selected || resolved.hover_fill.is_some() {
            d
        } else {
            self.wash(d, k, resolved.radius)
        }
    }
    /// A search field: a well with a magnifier, the native field, and a
    /// right-aligned shortcut hint.
    pub fn search(&self, field: Option<Entity<TextField>>, hint: Option<&str>) -> Div {
        let t = &self.t;
        let missing = field.is_none();
        let (c, m) = (&t.colors, &t.metrics);
        let resolved = self.also_class(self.resolve("input", "panel", "kit.search"), "search");
        let icon_color = resolved.quiet_text().unwrap_or(c.muted);
        let d = search_well(t)
            .child(self.symbol("magnifyingglass", m.symbol_inline, Weight::Medium, icon_color))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .children(field)
                    .when(missing, |d| {
                        d.child(
                            div()
                                .text_role(t, Text::Body)
                                .text_color(rgb(resolved.muted_text_color.unwrap_or(c.faint)))
                                .child("Search"),
                        )
                    }),
            )
            .children(hint.map(|hint| {
                div()
                    .flex_none()
                    .text_role(t, Text::Caption)
                    .text_color(rgb(icon_color))
                    .child(hint.to_string())
            }));
        apply_resolved_box(d, &resolved)
    }
    /// The drawn switch, for places a real view per control cannot work (a
    /// long scrolling list). Everywhere else host the real `NSSwitch`
    /// (`native_control::Kind::Switch`). It keeps the system switch's shape on
    /// macOS 26 (54×28 at regular size: a wide capsule knob in a capsule
    /// track) at the small size, and its knob slides on the layout spring.
    pub fn switch(&self, id: impl Into<SharedString>, on: bool) -> Stateful<Div> {
        let id = id.into();
        let resolved = self.resolve_control("switch", "panel", "kit.switch", id.as_ref());
        self.switch_with_resolved(id, on, &resolved, None)
    }
    /// How wide and high a switch is.
    pub fn switch_size(t: &Tokens) -> (f32, f32) {
        if t.aqua() { (32., 18.) } else { (36., 19.) }
    }
    /// With `control` it is a panel's own control: larger, its ground that
    /// colour while it is on, its knob white.
    pub(crate) fn switch_with_resolved(
        &self,
        id: SharedString,
        on: bool,
        resolved: &ResolvedControlStyle,
        control: Option<u32>,
    ) -> Stateful<Div> {
        let t = &self.t;
        let c = &t.colors;
        let k = key(&id);
        let pad = 2.;
        let (w, h) = control.map_or(Self::switch_size(t), |_| CONTROL_SWITCH);
        let at = animate(&self.values, k, f32::from(on), t.spring(Preset::Layout)).clamp(-0.1, 1.1);
        let values = self.values.clone();
        let knob = h - 2. * pad;
        let knob_w = if t.aqua() && control.is_none() { knob } else { (w * 0.6).round() };
        let off_bg = resolved.fill.unwrap_or_else(|| pm_design::mix(c.panel, c.text, 0.18));
        let on_bg = resolved.selected_fill.or(resolved.accent).or(control)
            .unwrap_or(if t.aqua() { 0xf86a19 } else { c.text });
        let track_bg = pm_design::mix(off_bg, on_bg, at.clamp(0., 1.));
        let track_bg = pm_design::mix(track_bg, if on { c.panel } else { c.text }, self.lift(k));
        let mut knob_div = div()
            .absolute()
            .top(px(pad))
            .left(px(pad + at * (w - knob_w - 2. * pad)))
            .w(px(knob_w))
            .h(px(knob))
            .bg(rgb(if on && !t.aqua() && control.is_none() { c.panel } else { 0xffffff }));
        if resolved.explicit_radius {
            knob_div = knob_div.rounded(px((resolved.radius - pad).max(0.)));
        } else {
            knob_div = knob_div.rounded_full();
        }
        if !t.aqua() && resolved.shadow != Some(false) {
            knob_div = knob_div.shadow(vec![shadow(ink(0x000000, 0.22), 1., 2., 0., false)]);
        }
        let mut d = div()
            .id(id)
            .relative()
            .flex_none()
            .w(px(w))
            .h(px(h))
            .rounded_full()
            .bg(rgb(track_bg))
            .role(Role::Switch)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .child(knob_div)
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        if values.borrow().get(&k).is_some_and(Animated::moving) {
                            window.request_animation_frame();
                        }
                    },
                )
                .absolute()
                .size_full(),
            );
        if resolved.explicit_radius {
            d = d.rounded(px(resolved.radius));
        }
        framed(d, resolved, 1., Styled::border).when(resolved.hidden, |d| d.hidden())
    }
    /// A checkbox (16 pt, 4 pt corner) or, with `round`, a radio button. On
    /// is a fill in the check's ink with the mark in the panel colour; off
    /// is a wash and a ring of the same ink. The ink is the look's
    /// checkbox family (`checkbox.ink`), `text` in the stock look.
    pub fn check(&self, id: impl Into<SharedString>, on: bool, round: bool) -> Stateful<Div> {
        let id = id.into();
        let resolved = self.resolve_control("checkbox", "panel", "kit.checkbox", id.as_ref());
        self.mark(id, if on { Toggled::True } else { Toggled::False }, round, resolved)
    }
    /// [`Self::check`], which may also stand between on and off (`Mixed`):
    /// some of what it stands for is on. A dash says so.
    pub(crate) fn mark(
        &self,
        id: SharedString,
        state: Toggled,
        round: bool,
        resolved: ResolvedControlStyle,
    ) -> Stateful<Div> {
        let t = &self.t;
        let on = state != Toggled::False;
        let lift = self.lift(key(&id));
        let c = &t.colors;
        let check = t.look_ink(Slot::checkbox_ink(on), Host::Kit).rgb;
        let size = 16.;
        let resolved = resolved.with_stock_radius(t.radius.xs);
        let d = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(size))
            .rounded(px(if round { size / 2. } else { resolved.radius }))
            .role(if round {
                Role::RadioButton
            } else {
                Role::CheckBox
            })
            .aria_toggled(state);
        let d = if on {
            let on_fill = resolved
                .selected_fill
                .or(resolved.accent)
                .or(resolved.fill)
                .unwrap_or(check);
            let mark_color = resolved.active_text_color.unwrap_or(c.panel);
            d.bg(rgb(pm_design::mix(on_fill, c.panel, lift))).child(if round {
                div()
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(mark_color))
                    .into_any_element()
            } else {
                let name = if state == Toggled::Mixed { "minus" } else { "checkmark" };
                self.symbol(name, 10., Weight::Semibold, mark_color)
            })
        } else {
            let off = d.bg(match resolved.fill {
                Some(fill) => rgb(pm_design::mix(fill, c.text, lift)),
                None => ink(check, t.translucency.hover + lift),
            });
            if resolved.shadow == Some(false) {
                off
            } else {
                off.shadow(vec![shadow(ink(check, 0.28), 0., 0., 0.5, true)])
            }
        };
        framed(d, &resolved, 1., Styled::border).when(resolved.hidden, |d| d.hidden())
    }
    /// A slider at `value` (0–1): a hairline track, the travelled part in
    /// `text` ink, a raised round knob. The view handles the drag.
    pub fn slider(&self, id: impl Into<SharedString>, value: f32) -> Stateful<Div> {
        let id = id.into();
        let resolved = self.resolve_control("slider", "panel", "kit.slider", id.as_ref());
        self.slider_with_resolved(id, value, &resolved, None)
    }
    /// With `control` it is a panel's own control: a knob of that colour, its
    /// edge always drawn, on a thicker track.
    pub(crate) fn slider_with_resolved(
        &self,
        id: SharedString,
        value: f32,
        resolved: &ResolvedControlStyle,
        control: Option<u32>,
    ) -> Stateful<Div> {
        let (t, c, k) = (&self.t, &self.t.colors, key(&id));
        let (knob, value) = (SLIDER_KNOB, value.clamp(0., 1.));
        let mut track = div()
            .w_full()
            .h(px(if control.is_some() { 8. } else { 4. }))
            .rounded_full()
            .bg(resolved.fill.map_or(ink(c.text, 0.14), rgb));
        let travelled = resolved.accent.or(resolved.active_fill).or(resolved.selected_fill);
        let mut filled = div()
            .h_full()
            .w(relative(value))
            .rounded_full()
            .bg(travelled.map_or(ink(c.text, 0.62 + self.lift(k)), rgb));
        let edged = control.is_some() || !t.aqua();
        let mut knob_el = div()
            .absolute()
            .left(relative(value))
            .ml(px(-knob * value))
            .size(px(knob))
            .rounded_full()
            .bg(rgb(if let Some(tc) = control.or(resolved.text_color) {
                tc
            } else if t.aqua() || t.scheme == pm_design::Scheme::Dark {
                c.text
            } else {
                c.raised
            }))
            // The editor's knob has no line: its ink parts it from the track.
            .when(edged, |d| d.shadow(control_edge(t)))
            .when(self.is_pressed(k), |d| {
                let halo = shadow(ink(c.text, t.translucency.pressed), 0., 0., 4., false);
                let edge = if edged { control_edge(t) } else { vec![] };
                d.shadow([vec![halo], edge].concat())
            });
        if resolved.explicit_radius {
            let radius = px(resolved.radius);
            track = track.rounded(radius);
            filled = filled.rounded(radius);
            knob_el = knob_el.rounded(radius);
        }
        if resolved.shadow == Some(false) {
            knob_el = knob_el.shadow_none();
        }
        let mut root = div()
            .id(id)
            .relative()
            .flex()
            .items_center()
            .h(px(t.metrics.field))
            .min_w(px(knob * 3.))
            .role(Role::Slider)
            .aria_numeric_value(f64::from(value))
            .child(track.child(filled))
            .child(knob_el);
        if let Some(h_val) = resolved.height {
            root = root.h(px(h_val));
        }
        if resolved.opacity < 1.0 {
            root = root.opacity(resolved.opacity);
        }
        root.when(resolved.hidden, |d| d.hidden())
    }
    /// A disclosure chevron for a section or tree row.
    /// Its ink is the look's disclosure family, `muted` in the stock look.
    pub fn disclosure(&self, open: bool) -> AnyElement {
        let resolved = self.resolve("disclosure", "panel", "kit.disclosure");
        let look_color = self.t.look_ink(Slot::DisclosureInk, Host::Kit).rgb;
        let color = resolved
            .text_color
            .or(resolved.muted_text_color)
            .unwrap_or(look_color);
        self.symbol(
            if open {
                "chevron.down"
            } else {
                "chevron.right"
            },
            self.t.metrics.symbol_inline - 2.,
            Weight::Semibold,
            color,
        )
    }
    /// A list or tree row: quiet text, a neutral fill when selected, no
    /// divider, glyph tile or count unless the caller's data needs one. The
    /// selection fill is the look's row family (`row.selected.fill`).
    pub fn row(&self, id: impl Into<SharedString>, selected: bool) -> Stateful<Div> {
        let (t, id) = (&self.t, id.into());
        let (c, m) = (&t.colors, &t.metrics);
        let k = key(&id);
        let fill = t.look_ink(Slot::RowSelectedFill, Host::Kit);
        let resolved = self.also_class(
            self.resolve_control("listItem", "panel", "kit.row", id.as_ref()),
            "row",
        );
        let fg = if selected {
            resolved.selected_text().unwrap_or(c.text)
        } else {
            resolved.text_color.unwrap_or(c.secondary)
        };
        let d = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.md))
            // The row's pitch stays `row`; its highlight is `list_gap`
            // shorter, centred, so two highlights never touch.
            .h(px(m.row - m.list_gap))
            .my(px(m.list_gap / 2.))
            .px(px(t.space.md))
            .rounded(px(m.inner_radius))
            .text_role(t, Text::Body)
            .text_color(rgb(fg))
            .aria_selected(selected)
            .when(selected, |d| d.bg(ink(fill.rgb, fill.alpha)));
        let resolved = resolved.when_selected(selected);
        let d = apply_resolved_interactive(d, &resolved);
        if selected || resolved.hover_fill.is_some() {
            d
        } else {
            self.wash(d, k, resolved.radius_or(m.inner_radius))
        }
    }
    /// The surface of a menu or popover drawn inside a window: `floating`
    /// with the menu elevation. (A popover with its own window is framed in
    /// glass by `popover_frame` and stays clear.)
    pub fn menu(&self) -> Div {
        let t = &self.t;
        let resolved = self.resolve_menu();
        let d = div()
            .flex()
            .flex_col()
            .relative()
            .p(px(t.space.xs))
            .corner(t, t.radius.lg)
            .bg(rgb(t.colors.floating))
            .elevated(t, Elevation::Menu)
            .text_role(t, Text::Body)
            .text_color(rgb(t.colors.text))
            .occlude()
            .child(crate::native_control::native_occlusion_backdrop());
        apply_resolved_box(d, &resolved)
    }
    /// A menu's one highlight, the first child of [`Kit::menu`]: `top` is the
    /// lit row's offset from the first row, `None` while nothing is lit (as
    /// the menu opens, and once the pointer has left). It appears on the row
    /// it lands on, glides between rows on the layout spring and fades out;
    /// the view keeps which row is lit in a `transient::Picker`.
    pub fn menu_light(&self, name: &str, top: Option<f32>) -> Div {
        let t = &self.t;
        let resolved = self.resolve_menu();
        let (lit, at) = (key(&format!("{name}.lit")), key(&format!("{name}.at")));
        let value = |k: u64| self.values.borrow().get(&k).map(|v| v.get());
        let before = value(lit).unwrap_or(0.);
        let fade = if top.is_some() {
            Preset::HoverIn
        } else {
            Preset::HoverOut
        };
        let shown = self
            .animate(lit, f32::from(top.is_some()), Some(fade))
            .clamp(0., 1.);
        let y = match top {
            // It travels only from a row that is lit.
            Some(top) => self.animate(at, top, (before > 0.05).then_some(Preset::Layout)),
            None => value(at).unwrap_or(0.),
        };
        let highlight = match resolved.selected_fill.or(resolved.accent) {
            Some(fill) => ink(fill, shown),
            None => ink(t.colors.text, t.translucency.selected * shown),
        };
        div()
            .absolute()
            .left(px(t.space.xs))
            .right(px(t.space.xs))
            .top(px(t.space.xs + y))
            .h(px(t.metrics.row))
            .rounded(px(t.radius.nested(resolved.radius, t.space.xs)))
            .bg(highlight)
    }
    /// A menu row: 28 pt, concentric in the menu (`lg − xs`). It draws no
    /// highlight of its own: the menu's [`Kit::menu_light`] is lit behind
    /// the row the pointer or the keyboard is on. `checked` reserves the
    /// leading mark column.
    pub fn menu_row(
        &self,
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        checked: Option<bool>,
        shortcut: Option<&str>,
    ) -> Stateful<Div> {
        let (t, id, label) = (&self.t, id.into(), label.into());
        let (c, m) = (&t.colors, &t.metrics);
        div()
            .id(id)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.sm))
            .h(px(m.row))
            .pl(px(t.space.sm))
            .pr(px(t.space.md))
            .role(Role::MenuItem)
            .aria_label(label.clone())
            .children(checked.map(|on| {
                div()
                    .flex()
                    .flex_none()
                    .justify_center()
                    .w(px(m.symbol_inline))
                    .when(on, |d| {
                        d.child(self.symbol(
                            "checkmark",
                            m.symbol_inline - 2.,
                            Weight::Semibold,
                            c.text,
                        ))
                    })
            }))
            .child(div().flex_1().min_w(px(0.)).truncate().child(label))
            .children(shortcut.map(|keys| {
                div()
                    .flex_none()
                    .text_role(t, Text::Caption)
                    .text_color(rgb(c.faint))
                    .child(keys.to_string())
            }))
    }
    /// Shared chrome for secondary windows. Content is inset 24 pt; callers
    /// supply rows and content so commands stay owned by the view.
    /// `reach` is how far the window's own buttons stand in its title's line
    /// (`side_window::buttons_reach`); none do under a bar of their own.
    pub fn utility_window(
        &self,
        title: &str,
        reach: [f32; 2],
        content: AnyElement,
        footer: Vec<AnyElement>,
    ) -> Div {
        let t = &self.t;
        div()
            .size_full()
            .flex()
            .bg(rgb(t.colors.window))
            .text_color(rgb(t.colors.text))
            .text_role(t, Text::Body)
            .font_family(pm_design::TEXT_FONT)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.utility_toolbar(title, reach))
                    .child(self.utility_content().child(content))
                    .when(!footer.is_empty(), |d| {
                        d.child(self.utility_footer().children(footer))
                    }),
            )
    }
    fn utility_toolbar(&self, title: &str, [left, right]: [f32; 2]) -> Div {
        let t = &self.t;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.md))
            .min_h(px(t.metrics.toolbar))
            .pl(px(t.space.xxl.max(left)))
            .pr(px(t.space.xxl.max(right)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_role(t, Text::Heading)
                    .child(title.to_owned()),
            )
    }
    fn utility_content(&self) -> Div {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .p(px(self.t.space.xxl))
    }
    fn utility_footer(&self) -> Div {
        let t = &self.t;
        div()
            .flex()
            .flex_none()
            .justify_end()
            .items_center()
            .gap(px(t.space.md))
            .px(px(t.space.xxl))
            .py(px(t.space.lg))
    }
    /// The default AppKit source-list row at medium sidebar size.
    pub const SIDEBAR_INSET: f32 = 10.;

    /// The same source-list row in Home and utility windows, a symbol or
    /// somebody's picture before its label.
    pub fn nav_row<'a>(
        &self,
        id: impl Into<SharedString>,
        mark: impl Into<RowMark<'a>>,
        label: String,
        count: Option<usize>,
        selected: bool,
    ) -> Stateful<Div> {
        self.nav_row_led(
            id,
            |ink| match mark.into() {
                RowMark::Symbol(symbol) => {
                    self.symbol(symbol, Self::NAV_SYMBOL, Weight::Regular, ink).into_any_element()
                }
                RowMark::Person(avatar) => crate::avatar::element(avatar, Self::NAV_SYMBOL).into_any_element(),
            },
            label,
            count,
            selected,
        )
    }
    /// The side of what leads a `nav_row`.
    pub const NAV_SYMBOL: f32 = 16.;
    /// `nav_row` led by something other than a symbol (a person's picture):
    /// `lead` gets the row's symbol colour.
    pub fn nav_row_led(
        &self,
        id: impl Into<SharedString>,
        lead: impl FnOnce(u32) -> AnyElement,
        label: String,
        count: Option<usize>,
        selected: bool,
    ) -> Stateful<Div> {
        let t = &self.t;
        let id = id.into();
        let key = key(&id);
        let own = self.resolve_control("listItem", "sidebar", "kit.navRow", id.as_ref());
        let resolved = ResolvedControlStyle {
            // A radius from the `row` class leaves the highlight's own.
            explicit_radius: own.explicit_radius,
            ..self.also_class(own, "row")
        }
        .with_stock_radius(t.space.md);
        let gap = t.metrics.list_gap;
        let (fg, sym_color) = if selected {
            let ink = resolved.selected_text().unwrap_or(t.colors.text);
            (ink, ink)
        } else {
            (
                resolved.text_color.unwrap_or(t.colors.text),
                resolved.quiet_text().unwrap_or(t.colors.muted),
            )
        };
        let row = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            // A 32 pt pitch; the highlight `list_gap` shorter and centred,
            // so Recents and Trash never touch.
            .h(px(t.metrics.nav_row - gap))
            .my(px(gap / 2.))
            .px(px(t.space.md))
            .gap(px(t.space.md))
            .rounded(px(resolved.radius))
            .text_size(px(t.text_size.base))
            .font_weight(FontWeight::NORMAL)
            .line_height(px(16.))
            .text_color(rgb(fg))
            .aria_selected(selected)
            .when(selected, |d| {
                d.bg(ink(t.colors.text, t.translucency.selected))
            })
            .role(Role::Button)
            .aria_label(match count {
                Some(n) => format!("{label}, {n}"),
                None => label.clone(),
            })
            .child(lead(sym_color))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .children(count.map(|n| {
                div()
                    .flex_none()
                    .text_role(t, Text::Caption)
                    .font_features(tabular())
                    .text_color(rgb(resolved.muted_text_color.unwrap_or(t.colors.muted)))
                    .child(n.to_string())
            }));
        let resolved = resolved.when_selected(selected);
        let row = apply_resolved_interactive(row, &resolved);
        if selected || resolved.hover_fill.is_some() {
            row
        } else {
            self.wash(row, key, resolved.radius)
        }
    }
    pub fn vertical_separator(&self) -> Div {
        let (d, width) = self.hairline();
        d.w(width)
    }
    /// A physical-pixel hairline, shared by grouped rows.
    pub fn separator(&self) -> Div {
        let (d, height) = self.hairline();
        d.h(height)
    }
    /// A separator's ink and how thick it is.
    fn hairline(&self) -> (Div, Pixels) {
        let (t, resolved) = (&self.t, self.resolve("divider", "panel", "kit.divider"));
        let color = resolved.border_color.or(resolved.fill);
        let d = div()
            .flex_none()
            .bg(color.map_or(ink(t.colors.text, t.translucency.hover), rgb));
        let thickness = if resolved.border_width > 0.0 {
            resolved.border_width
        } else {
            1. / self.scale
        };
        (d.when(resolved.hidden, |d| d.hidden()), px(thickness))
    }
    /// A Settings-anatomy card: rows grouped on a soft fill, no outline.
    pub fn card(&self) -> Div {
        let t = &self.t;
        let resolved = self
            .resolve("card", "panel", "kit.card")
            .with_stock_radius(t.metrics.group_radius);
        let d = div()
            .flex()
            .flex_col()
            .corner(t, t.metrics.group_radius)
            .bg(ink(t.colors.text, t.translucency.hover));
        apply_resolved_box(d, &resolved)
    }
    /// A card row: title over description on the leading side, one
    /// natural-width control trailing.
    pub fn form_row(&self, title: &str, description: Option<&str>, control: AnyElement) -> Div {
        let t = &self.t;
        div()
            .flex()
            .items_center()
            .gap(px(t.space.xl))
            .min_h(px(t.metrics.form_row))
            .px(px(t.space.lg + t.space.hair))
            .py(px(t.space.md + t.space.hair))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .gap(px(t.space.hair))
                    .child(
                        div()
                            .text_role(t, Text::Title)
                            .text_color(rgb(t.colors.text))
                            .child(title.to_string()),
                    )
                    .children(description.map(|line| {
                        div()
                            .text_role(t, Text::Body)
                            .text_color(rgb(t.colors.muted))
                            .child(line.to_string())
                    })),
            )
            .child(div().flex_none().child(control))
    }
    /// A determinate bar (`Some(0–1)`) or an indeterminate pulse. Track and
    /// fill are the look's progress family (`progress.track`, `.fill`).
    pub fn progress(&self, value: Option<f32>) -> Div {
        let (t, c) = (&self.t, &self.t.colors);
        let (track_ink, fill) = (
            t.look_ink(Slot::ProgressTrack, Host::Kit),
            t.look_ink(Slot::ProgressFill, Host::Kit),
        );
        let own = self.resolve("progress", "panel", "kit.progress");
        // A radius from the `badge` class leaves the capsule.
        let explicit_radius = own.explicit_radius;
        let resolved = self.also_class(own, "badge");
        // A capsule by its half height, not `rounded_full`: that clip hides
        // every child, so the bar drew no fill and no pulse.
        let height = resolved.height.unwrap_or(4.);
        let radius = explicit_radius.then_some(px(resolved.radius));
        let track = div()
            .w_full()
            .h(px(height))
            .rounded(radius.unwrap_or(px(height / 2.)))
            .overflow_hidden()
            .bg(resolved.fill.map_or(ink(track_ink.rgb, track_ink.alpha), rgb));
        let bar = match value {
            Some(value) => {
                let done = resolved.accent.or(resolved.selected_fill);
                let mut inner = div()
                    .h_full()
                    .w(relative(value.clamp(0., 1.)))
                    .rounded_full()
                    .bg(done.map_or(ink(fill.rgb, fill.alpha), rgb));
                if let Some(radius) = radius {
                    inner = inner.rounded(radius);
                }
                track.child(inner)
            }
            None => track.child(
                div().size_full().bg(ink(c.text, 0.5)).with_animation(
                    "progress",
                    Animation::new(std::time::Duration::from_millis(1200))
                        .repeat()
                        .with_easing(pulsating_between(0.25, 0.9)),
                    |this, delta| this.opacity(delta),
                ),
            ),
        };
        if resolved.opacity < 1.0 {
            bar.opacity(resolved.opacity)
        } else {
            bar
        }
    }
    /// A centred empty state: one quiet glyph, a title, one line, and the
    /// caller may append a single action.
    pub fn empty_state(&self, symbol: &str, title: &str, detail: &str) -> Div {
        empty_state_at_scale(&self.t, self.scale, symbol, title, detail)
    }
    /// A toast or inline banner: a raised strip with a state glyph.
    pub fn banner(&self, symbol: &str, tint: u32, text: impl Into<SharedString>) -> Div {
        let t = &self.t;
        let resolved = self
            .resolve("banner", "panel", "kit.banner")
            .with_stock_radius(t.radius.lg);
        let d = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.md))
            .min_h(px(t.metrics.control + t.space.md))
            .px(px(t.space.lg))
            .corner(t, t.radius.lg)
            .bg(rgb(t.colors.floating))
            .elevated(t, Elevation::Menu)
            .text_role(t, Text::Body)
            .text_color(rgb(t.colors.text))
            .child(self.symbol(symbol, t.metrics.symbol_panel, Weight::Medium, tint))
            .child(text.into());
        apply_resolved_box(d, &resolved)
    }
}

/// Interactive callbacks and transient UI state passed to
/// [`Kit::render_component_interactive`].
#[derive(Clone)]
pub struct ComponentInteraction {
    pub on_command: Rc<dyn Fn(String, Option<serde_json::Value>)>,
    pub on_value_change: Option<Rc<dyn Fn(String, serde_json::Value)>>,
    pub focused_input: Option<String>,
    pub on_focus_input:
        Option<Rc<dyn Fn(Option<(String, Option<String>, Option<serde_json::Value>)>)>>,
    /// Set for what is mounted in the drawn toolbar.
    pub(crate) bar: Option<BarSeat>,
}

/// What the drawn toolbar gives the components in it: each control is one of
/// the bar's own, which the keyboard reaches, and its menus are the bar's.
#[derive(Clone)]
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) struct BarSeat {
    /// Takes the control with this id, its corner as round as said.
    pub take: Rc<dyn Fn(Stateful<Div>, &str, f32) -> Stateful<Div>>,
    /// Opens the menu of the control with this id.
    pub open: Rc<dyn Fn(&str, &mut Window, &mut App)>,
    /// The text field of the input with this id.
    pub field: Rc<dyn Fn(&str) -> Option<AnyElement>>,
    /// The corner of what stands in a container, concentric with its own.
    pub round: Option<f32>,
}

impl ComponentInteraction {
    /// Creates an interaction configuration with only a command dispatcher and no
    /// local state or focus hooks.
    pub fn command_only(on_command: Rc<dyn Fn(String, Option<serde_json::Value>)>) -> Self {
        Self {
            on_command,
            on_value_change: None,
            focused_input: None,
            on_focus_input: None,
            bar: None,
        }
    }
    fn take(&self, d: Stateful<Div>, id: &str, radius: f32) -> Stateful<Div> {
        match &self.bar {
            Some(bar) => (bar.take)(d, id, radius),
            None => d,
        }
    }
    /// For what stands in a container of this style.
    fn inside(&self, style: &ResolvedControlStyle, t: &Tokens) -> Self {
        let mut inside = self.clone();
        if let Some(bar) = &mut inside.bar {
            let air = style.padding_x.unwrap_or(0.).min(style.padding_y.unwrap_or(0.));
            bar.round = Some(t.radius.nested(style.radius, air));
        }
        inside
    }
}

/// How wide a slider and an input stand in the toolbar, and the air at both
/// ends of a button's words.
const BAR_SLIDER: f32 = 96.;
const BAR_INPUT: f32 = 120.;
const BAR_PAD: f32 = 10.;

/// Parsed numeric range and current value for a mounted `Slider` component.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliderSpecRange {
    pub min: f64,
    pub max: f64,
    pub step: Option<f64>,
    pub value: f64,
}

impl Kit {
    /// Renders a sanctioned [`UiComponentSpec`] tree with interactive live
    /// state and focus callbacks.
    pub fn render_component_interactive(
        &self,
        spec: &UiComponentSpec,
        state: &serde_json::Value,
        interaction: &ComponentInteraction,
    ) -> AnyElement {
        self.render_component_node(spec, state, interaction, 1)
    }

    /// How a component looks in the toolbar: what both platforms agree on,
    /// painted for the kinds that stand on a ground there.
    pub(crate) fn bar_style(&self, spec: &UiComponentSpec) -> ResolvedControlStyle {
        use {UiComponentKind::*, pm_design::ControlShape};
        let t = &self.t;
        let mut style =
            crate::native::toolbar_style::resolve_component_style(t, &self.controls, spec.kind, "toolbar", spec);
        if matches!(spec.kind, Button | IconButton | Toggle | MenuButton | Select) {
            style.selected_fill = style.selected_fill.or(style.active_fill).or(Some(t.colors.selected_fill));
            if spec.kind != IconButton && spec.label.as_ref().is_some_and(|label| !label.is_empty()) {
                style.padding_x.get_or_insert(BAR_PAD);
            }
        }
        if !matches!(spec.kind, Label | Icon | Divider | Spacer | Progress | Slider | Switch | Checkbox) {
            style.has_override = true;
            if !style.material.is_glass() {
                style.shadow.get_or_insert(false);
            }
            // A capsule round controls is as round as they are and its air.
            let round = matches!(style.shape, ControlShape::Capsule | ControlShape::Pill);
            if round && style.height.is_none() && style.radius == t.metrics.control / 2. {
                style.radius = t.radius.around(style.radius, style.padding_y.unwrap_or(0.));
            }
            // A colour alone would draw a line a point wide.
            style.border_color = style.border_color.filter(|_| style.border_width > 0.);
        }
        style
    }

    fn render_component_node(
        &self,
        spec: &UiComponentSpec,
        state: &serde_json::Value,
        interaction: &ComponentInteraction,
        depth: usize,
    ) -> AnyElement {
        if depth > pm_design::MAX_COMPONENT_DEPTH
            || is_protected_ui_target(&spec.id).is_some()
        {
            return div().into_any_element();
        }

        let surface = if spec.kind == UiComponentKind::TabBar { "panelHeader" } else { "panel" };
        let resolved = if let Some(bar) = &interaction.bar {
            let mut resolved = self.bar_style(spec);
            if let Some(round) = bar.round.filter(|_| !resolved.explicit_radius) {
                resolved.radius = round;
            }
            resolved
        } else {
            let mut resolved = self.resolve(component_class(spec.kind).0, surface, &spec.id);
            if let Some(inline) = &spec.style {
                resolved.overlay(inline, &self.t);
            }
            component_material(&mut resolved, spec.kind, &self.t);
            resolved
        };
        if resolved.hidden {
            return div().hidden().into_any_element();
        }

        match spec.kind {
            UiComponentKind::Row
            | UiComponentKind::Group
            | UiComponentKind::Glass
            | UiComponentKind::Column
            | UiComponentKind::Stack
            | UiComponentKind::Card
            | UiComponentKind::Section => {
                self.render_component_container(spec, state, interaction, depth, resolved)
            }
            // Words without a ground of their own keep off a group's ends.
            UiComponentKind::Label | UiComponentKind::Switch | UiComponentKind::Checkbox
                if interaction.bar.is_some() && depth > 1 && resolved.padding_x.is_none() =>
            {
                let words = self.render_component_control(spec, state, interaction, depth, resolved);
                div().flex_none().px(px(self.t.space.sm)).child(words).into_any_element()
            }
            _ => self.render_component_control(spec, state, interaction, depth, resolved),
        }
    }

    /// Apart from the controls, whose locals would stand on the stack once
    /// for every level of a nested component.
    fn render_component_container(
        &self,
        spec: &UiComponentSpec,
        state: &serde_json::Value,
        interaction: &ComponentInteraction,
        depth: usize,
        resolved: ResolvedControlStyle,
    ) -> AnyElement {
        let t = &self.t;
        let c = &t.colors;
        let in_bar = interaction.bar.is_some();
        let interaction = &interaction.inside(&resolved, t);
        let a11y_label = spec.effective_accessibility_label();
        let el_id = SharedString::from(format!("comp-{}", spec.id));
        match spec.kind {
            UiComponentKind::Row | UiComponentKind::Group | UiComponentKind::Glass => {
                let mut d = div()
                    .id(el_id)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(resolved.gap.unwrap_or(t.space.xs)))
                    .aria_label(a11y_label);
                for child in &spec.children {
                    d = d.child(self.render_component_node(child, state, interaction, depth + 1));
                }
                let style = if in_bar || resolved.material.is_glass() || spec.kind == UiComponentKind::Glass {
                    resolved
                } else {
                    resolved.with_stock_radius(0.)
                };
                apply_resolved_box(d, &style).into_any_element()
            }
            UiComponentKind::Column => {
                let mut d = div()
                    .id(el_id)
                    .flex()
                    .flex_col()
                    .gap(px(resolved.gap.unwrap_or(t.space.xs)))
                    .aria_label(a11y_label);
                for child in &spec.children {
                    d = d.child(self.render_component_node(child, state, interaction, depth + 1));
                }
                let style = if in_bar || resolved.material.is_glass() || spec.kind == UiComponentKind::Glass {
                    resolved
                } else {
                    resolved.with_stock_radius(0.)
                };
                apply_resolved_box(d, &style).into_any_element()
            }
            UiComponentKind::Stack => {
                let mut d = div().id(el_id).relative().flex().aria_label(a11y_label);
                for child in &spec.children {
                    d = d.child(self.render_component_node(child, state, interaction, depth + 1));
                }
                apply_resolved_box(d, &resolved).into_any_element()
            }
            UiComponentKind::Card => {
                let mut d = self
                    .card()
                    .id(el_id)
                    .p(px(resolved.padding_x.unwrap_or(t.space.md)))
                    .gap(px(resolved.gap.unwrap_or(t.space.sm)))
                    .aria_label(a11y_label);
                for child in &spec.children {
                    d = d.child(self.render_component_node(child, state, interaction, depth + 1));
                }
                apply_resolved_box(d, &resolved.with_stock_radius(t.metrics.group_radius))
                    .into_any_element()
            }
            UiComponentKind::Section => {
                let open = live_component_value(spec, state).and_then(|v| v.as_bool()).unwrap_or(true);
                let title = spec.label.clone().unwrap_or_else(|| a11y_label.clone());
                let mut hdr = div()
                    .id(SharedString::from(format!("comp-sec-{}", spec.id)))
                    .flex()
                    .items_center()
                    .gap(px(t.space.xs))
                    .role(Role::Button)
                    .aria_label(title.clone())
                    .child(self.disclosure(open))
                    .child(
                        div()
                            .text_role(t, Text::Title)
                            .text_color(rgb(resolved.text_color.unwrap_or(c.text)))
                            .child(title),
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                if !resolved.disabled
                    && let Some(cmd) = safe_component_command(spec.command.as_deref())
                {
                    let (on_cmd, cmd_args) = (interaction.on_command.clone(), spec.command_args.clone());
                    hdr = hdr.on_click(move |_, _, _| on_cmd(cmd.clone(), cmd_args.clone()));
                }
                let mut d = div()
                    .id(el_id)
                    .flex()
                    .flex_col()
                    .gap(px(resolved.gap.unwrap_or(t.space.xs)))
                    .child(hdr);
                if open {
                    for child in &spec.children {
                        d = d.child(self.render_component_node(
                            child,
                            state,
                            interaction,
                            depth + 1,
                        ));
                    }
                }
                apply_resolved_box(d, &resolved).into_any_element()
            }
            _ => unreachable!("not a container"),
        }
    }

    fn render_component_control(
        &self,
        spec: &UiComponentSpec,
        state: &serde_json::Value,
        interaction: &ComponentInteraction,
        depth: usize,
        resolved: ResolvedControlStyle,
    ) -> AnyElement {
        let in_bar = interaction.bar.is_some();
        let t = &self.t;
        let c = &t.colors;
        let m = &t.metrics;
        let a11y_label = spec.effective_accessibility_label();
        let state_key = effective_component_state_key(spec);
        let live_value = live_component_value(spec, state);
        let safe_cmd = safe_component_command(spec.command.as_deref());
        let cmd_args = spec.command_args.clone();
        let el_id = SharedString::from(format!("comp-{}", spec.id));
        match spec.kind {
            UiComponentKind::Spacer if in_bar => {
                div().flex_none().w(px(resolved.gap.unwrap_or(8.))).into_any_element()
            }
            UiComponentKind::Divider if in_bar => div()
                .flex_none()
                .w(px(1.))
                .h(px(18.))
                .bg(rgb(resolved.border_color.unwrap_or(c.separator)))
                .into_any_element(),
            UiComponentKind::Divider => {
                let vertical = spec.variant.as_deref() == Some("vertical");
                let mut d = if vertical {
                    self.vertical_separator()
                } else {
                    self.separator()
                };
                if let Some(col) = resolved.border_color.or(resolved.fill) {
                    d = d.bg(rgb(col));
                }
                d.into_any_element()
            }
            UiComponentKind::Spacer => {
                let d = div().flex_1().min_w(px(t.space.xs)).min_h(px(t.space.xs));
                apply_resolved_box(d, &resolved).into_any_element()
            }
            UiComponentKind::Button | UiComponentKind::Toggle => {
                let is_toggle = spec.kind == UiComponentKind::Toggle;
                let active = live_value.and_then(|v| v.as_bool()).unwrap_or(false);
                let variant = spec
                    .variant
                    .as_deref()
                    .or(resolved.variant.as_deref())
                    .unwrap_or("neutral");
                let kind = match variant {
                    "primary" | "accent" => Button::Primary,
                    "quiet" | "subtle" => Button::Quiet,
                    "destructive" => Button::Destructive,
                    _ => Button::Neutral,
                };
                let label = spec.label.clone().unwrap_or_default();
                let mut effective = resolved.clone().when_selected(active);
                if active {
                    effective.text_color = effective.selected_text();
                }
                let only = spec.icon.as_deref().filter(|_| in_bar && label.is_empty());
                let mut btn = match only {
                    Some(icon) => self.icon_button_with_resolved(
                        el_id.clone(),
                        icon,
                        a11y_label.clone(),
                        spec.tooltip.clone().map(SharedString::from),
                        active,
                        None,
                        &resolved,
                    ),
                    None => self.button_with_resolved(
                        el_id.clone(),
                        label,
                        kind,
                        spec.icon.as_deref(),
                        None,
                        &effective,
                    ),
                };
                if active
                    && effective.fill.is_none()
                {
                    btn = btn.bg(rgb(c.selected_fill));
                }
                if is_toggle {
                    btn = btn
                        .aria_toggled(if active { Toggled::True } else { Toggled::False });
                } else {
                    btn = btn.aria_label(a11y_label);
                }
                if let Some(tip) = spec.tooltip.as_ref().filter(|_| only.is_none()) {
                    btn = btn.tooltip(self.tooltip(tip.clone()));
                }
                btn = btn.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                if effective.disabled {
                    self.disabled(btn).into_any_element()
                } else {
                    btn = interaction.take(btn, &el_id, resolved.radius);
                    if is_toggle {
                        btn = attach_boolean_toggle_click(
                            btn,
                            !active,
                            state_key,
                            safe_cmd,
                            cmd_args,
                            interaction,
                        );
                    } else if let Some(cmd) = safe_cmd {
                        let on_cmd = interaction.on_command.clone();
                        btn = btn.on_click(move |_, _, _| on_cmd(cmd.clone(), cmd_args.clone()));
                    }
                    btn.into_any_element()
                }
            }
            UiComponentKind::IconButton => {
                let active = live_value.and_then(|v| v.as_bool()).unwrap_or(false);
                let sym = spec.icon.as_deref().unwrap_or("star");
                let mut btn = self.icon_button_with_resolved(
                    el_id.clone(),
                    sym,
                    a11y_label,
                    spec.tooltip.clone().map(SharedString::from),
                    active,
                    None,
                    &resolved,
                );
                btn = btn.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                if resolved.disabled {
                    self.disabled(btn).into_any_element()
                } else {
                    btn = interaction.take(btn, &el_id, resolved.radius);
                    if let Some(cmd) = safe_cmd {
                        let on_cmd = interaction.on_command.clone();
                        btn = btn.on_click(move |_, _, _| on_cmd(cmd.clone(), cmd_args.clone()));
                    }
                    btn.into_any_element()
                }
            }
            UiComponentKind::Switch => {
                let on = live_value.and_then(|v| v.as_bool()).unwrap_or(false);
                let mut sw = self
                    .switch(el_id.clone(), on)
                    .aria_label(a11y_label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                if let Some(tip) = &spec.tooltip {
                    sw = sw.tooltip(self.tooltip(tip.clone()));
                }
                if !resolved.disabled {
                    sw = attach_boolean_toggle_click(
                        interaction.take(sw, &el_id, Self::switch_size(t).1 / 2.),
                        !on,
                        state_key,
                        safe_cmd,
                        cmd_args,
                        interaction,
                    );
                }
                let sw_el = if resolved.disabled {
                    self.disabled(sw).into_any_element()
                } else {
                    sw.into_any_element()
                };
                if let Some(label) = &spec.label
                    && !label.is_empty()
                {
                    let row = div()
                        .flex()
                        .items_center()
                        .gap(px(resolved.gap.unwrap_or(t.space.sm)))
                        .child(sw_el)
                        .child(
                            div()
                                .text_role(t, Text::Label)
                                .text_color(rgb(resolved.text_color.unwrap_or(c.text)))
                                .child(label.clone()),
                        );
                    row.into_any_element()
                } else {
                    sw_el
                }
            }
            UiComponentKind::Checkbox => {
                let on = live_value.and_then(|v| v.as_bool()).unwrap_or(false);
                let round = spec.variant.as_deref() == Some("radio");
                let mut chk = self
                    .check(el_id.clone(), on, round)
                    .aria_label(a11y_label.clone())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                if let Some(tip) = &spec.tooltip {
                    chk = chk.tooltip(self.tooltip(tip.clone()));
                }
                if !resolved.disabled {
                    chk = attach_boolean_toggle_click(
                        interaction.take(chk, &el_id, t.radius.xs),
                        !on,
                        state_key,
                        safe_cmd,
                        cmd_args,
                        interaction,
                    );
                }
                let chk_el = if resolved.disabled {
                    self.disabled(chk).into_any_element()
                } else {
                    chk.into_any_element()
                };
                if let Some(label) = &spec.label
                    && !label.is_empty()
                {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(resolved.gap.unwrap_or(t.space.sm)))
                        .child(chk_el)
                        .child(
                            div()
                                .text_role(t, Text::Label)
                                .text_color(rgb(resolved.text_color.unwrap_or(c.text)))
                                .child(label.clone()),
                        )
                        .into_any_element()
                } else {
                    chk_el
                }
            }
            UiComponentKind::Slider => {
                let range = parse_slider_spec_range(spec.value.as_ref(), live_value);
                let norm = slider_normalized_value(range);
                let bounds_cell: Rc<std::cell::Cell<Option<Bounds<Pixels>>>> =
                    Rc::new(std::cell::Cell::new(None));
                let capture_cell = bounds_cell.clone();
                let mut sl = self
                    .slider(el_id.clone(), norm)
                    .aria_label(a11y_label)
                    .min_w(px(if in_bar { BAR_SLIDER } else { 72. }))
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                capture_cell.set(Some(bounds));
                            },
                            |_, _, _, _| (),
                        )
                        .absolute()
                        .size_full(),
                    );
                if let Some(tip) = &spec.tooltip {
                    sl = sl.tooltip(self.tooltip(tip.clone()));
                }
                if resolved.disabled {
                    sl = sl.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                    self.disabled(sl).into_any_element()
                } else {
                    let last_val = Rc::new(std::cell::Cell::new(range.value));
                    let emit_slider = {
                        let bounds_cell = bounds_cell.clone();
                        let state_key = state_key.clone();
                        let on_value_change = interaction.on_value_change.clone();
                        let safe_cmd = safe_cmd.clone();
                        let cmd_args = cmd_args.clone();
                        let on_cmd = interaction.on_command.clone();
                        let min = range.min;
                        let max = range.max;
                        let step = range.step;
                        move |x: Pixels, only_if_changed: bool| {
                            let Some(b) = bounds_cell.get() else {
                                return;
                            };
                            let w = f32::from(b.size.width);
                            if w <= 0. {
                                return;
                            }
                            let click_norm =
                                ((f32::from(x) - f32::from(b.origin.x)) / w).clamp(0., 1.);
                            let val =
                                slider_value_from_norm(min, max, step, f64::from(click_norm));
                            if only_if_changed && (val - last_val.get()).abs() <= f64::EPSILON {
                                return;
                            }
                            last_val.set(val);
                            let json_val = serde_json::json!(val);
                            if let (Some(key), Some(on_change)) = (&state_key, &on_value_change) {
                                on_change(key.clone(), json_val.clone());
                            }
                            if let Some(cmd) = &safe_cmd {
                                let next_args =
                                    merge_command_args_with_value(cmd_args.as_ref(), json_val);
                                on_cmd(cmd.clone(), Some(next_args));
                            }
                        }
                    };
                    let emit_down = emit_slider.clone();
                    let emit_move = emit_slider;
                    sl = interaction
                        .take(sl, &el_id, t.radius.xs)
                        .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            emit_down(e.position.x, false);
                        })
                        .on_mouse_move(move |e: &MouseMoveEvent, _, cx| {
                            if e.pressed_button == Some(MouseButton::Left) {
                                cx.stop_propagation();
                                emit_move(e.position.x, true);
                            }
                        });
                    sl.into_any_element()
                }
            }
            UiComponentKind::Input => {
                let text_val = live_value
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_owned();
                let placeholder = spec
                    .label
                    .as_deref()
                    .or(spec.tooltip.as_deref())
                    .unwrap_or("")
                    .to_owned();
                let is_focused = !resolved.disabled
                    && state_key
                        .as_deref()
                        .is_some_and(|k| interaction.focused_input.as_deref() == Some(k));
                // The bar's inputs are the interface's own text fields.
                if let Some(field) = interaction.bar.as_ref().filter(|_| !resolved.disabled).and_then(|bar| (bar.field)(&el_id)) {
                    let mut well = div()
                        .id(el_id)
                        .flex()
                        .items_center()
                        .gap(px(t.space.xs))
                        .h(px(m.control))
                        .w(px(BAR_INPUT))
                        .px(px(t.space.md))
                        .children(spec.icon.as_deref().map(|sym| {
                            self.symbol(sym, m.symbol_inline, Weight::Medium, c.muted)
                        }))
                        .child(div().flex_1().min_w_0().child(field))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                    if let Some(tip) = &spec.tooltip {
                        well = well.tooltip(self.tooltip(tip.clone()));
                    }
                    return apply_resolved_box(well, &resolved).into_any_element();
                }
                let mut field = div()
                    .id(el_id)
                    .role(Role::TextInput)
                    .aria_label(a11y_label)
                    .flex()
                    .items_center()
                    .gap(px(t.space.xs))
                    .h(px(m.control))
                    .min_w(px(96.))
                    .px(px(t.space.md))
                    .well(t, m.control_radius)
                    .text_role(t, Text::Body)
                    .text_color(rgb(if text_val.is_empty() {
                        c.faint
                    } else {
                        c.text
                    }))
                    .children(spec.icon.as_deref().map(|sym| {
                        self.symbol(sym, m.symbol_inline, Weight::Medium, c.muted)
                    }));
                if !text_val.is_empty() {
                    field = field.child(if is_focused {
                        format!("{text_val}|")
                    } else {
                        text_val
                    });
                } else if is_focused {
                    field = field.child(
                        div()
                            .flex()
                            .items_center()
                            .child(div().text_color(rgb(c.focus)).child("|"))
                            .when(!placeholder.is_empty(), |d| {
                                d.child(div().text_color(rgb(c.faint)).child(placeholder))
                            }),
                    );
                } else {
                    field = field.child(placeholder);
                }
                field = field.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                field = apply_resolved_interactive(field, &resolved);
                if is_focused {
                    field = field.border(px(1.5)).border_color(rgb(c.focus));
                }
                if let Some(tip) = &spec.tooltip {
                    field = field.tooltip(self.tooltip(tip.clone()));
                }
                if resolved.disabled {
                    self.disabled(field).into_any_element()
                } else {
                    if let (Some(key), Some(on_focus)) =
                        (state_key.clone(), interaction.on_focus_input.clone())
                    {
                        let focus_cmd = safe_cmd.clone();
                        let focus_args = cmd_args.clone();
                        field = field.on_click(move |_, _, _| {
                            on_focus(Some((key.clone(), focus_cmd.clone(), focus_args.clone())));
                        });
                    } else if let Some(cmd) = safe_cmd {
                        let on_cmd = interaction.on_command.clone();
                        field = field.on_click(move |_, _, _| on_cmd(cmd.clone(), cmd_args.clone()));
                    }
                    field.into_any_element()
                }
            }
            UiComponentKind::Segmented | UiComponentKind::TabBar => {
                let is_tab_bar = spec.kind == UiComponentKind::TabBar;
                let selected_id = live_value.and_then(|v| v.as_str());
                let mut track = div()
                    .id(el_id)
                    .role(if is_tab_bar { Role::TabList } else { Role::Group })
                    .aria_label(a11y_label)
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(resolved.gap.unwrap_or(2.)))
                    .p(px(2.))
                    .rounded(px(m.control_radius))
                    .bg(ink(c.text, t.translucency.hover));
                track = apply_resolved_box(track, &resolved);
                if spec.options.is_empty() && !spec.children.is_empty() {
                    for child in &spec.children {
                        track = track.child(self.render_component_node(
                            child,
                            state,
                            interaction,
                            depth + 1,
                        ));
                    }
                    return track.into_any_element();
                }
                let seg_radius = t.radius.nested(resolved.radius, 2.);
                for opt in &spec.options {
                    if is_protected_ui_target(&opt.id).is_some() {
                        continue;
                    }
                    let is_active = if let Some(sid) = selected_id {
                        sid == opt.id.as_str()
                    } else {
                        opt.active.unwrap_or(false)
                    };
                    let opt_cmd = safe_component_command(
                        opt.command.as_deref().or(spec.command.as_deref()),
                    );
                    let opt_args = cmd_args
                        .clone()
                        .or_else(|| Some(serde_json::json!(opt.id)));
                    let fg = if is_active {
                        resolved.selected_text().unwrap_or(c.text)
                    } else {
                        resolved.text_color.unwrap_or(c.secondary)
                    };
                    let seg_id = SharedString::from(format!("comp-{}-{}", spec.id, opt.id));
                    let mut seg = div()
                        .id(seg_id.clone())
                        .role(if is_tab_bar {
                            Role::Tab
                        } else {
                            Role::RadioButton
                        })
                        .aria_label(opt.label.clone())
                        .aria_selected(is_active)
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .gap(px(t.space.xs))
                        .h(px((resolved.height.unwrap_or(m.control) - 4.).max(16.)))
                        .px(px(resolved.padding_x.unwrap_or(t.space.md)))
                        .rounded(px(seg_radius))
                        .text_role(t, Text::Label)
                        .text_color(rgb(fg))
                        .when(is_active, |d| {
                            d.bg(rgb(resolved.selected_fill.unwrap_or(c.raised)))
                        })
                        .when(!is_active && resolved.hover_fill.is_some(), |d| {
                            let hf = resolved.hover_fill.unwrap_or(c.hover);
                            d.hover_style(move |s| s.bg(rgb(hf)))
                        })
                        .when(!is_active && resolved.hover_fill.is_none(), |d| {
                            d.hover_style(|s| s.bg(rgb(c.hover)))
                        })
                        .children(opt.icon.as_deref().map(|sym| {
                            self.symbol(sym, m.symbol_inline, Weight::Medium, fg)
                        }))
                        .child(opt.label.clone())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                    if let Some(tip) = &opt.tooltip {
                        seg = seg.tooltip(self.tooltip(tip.clone()));
                    }
                    if !resolved.disabled
                        && (opt_cmd.is_some()
                            || (state_key.is_some() && interaction.on_value_change.is_some()))
                    {
                        let on_cmd = interaction.on_command.clone();
                        let on_change = interaction.on_value_change.clone();
                        let key = state_key.clone();
                        let opt_id = opt.id.clone();
                        seg = interaction.take(seg, &seg_id, seg_radius).on_click(move |_, _, _| {
                            if let (Some(k), Some(cb)) = (&key, &on_change) {
                                cb(k.clone(), serde_json::json!(opt_id));
                            }
                            if let Some(cmd) = &opt_cmd {
                                on_cmd(cmd.clone(), opt_args.clone());
                            }
                        });
                    }
                    track = track.child(seg);
                }
                if resolved.disabled {
                    self.disabled(track).into_any_element()
                } else {
                    track.into_any_element()
                }
            }
            UiComponentKind::Select | UiComponentKind::MenuButton => {
                let is_select = spec.kind == UiComponentKind::Select;
                let selected_id = live_value.and_then(|v| v.as_str());
                let (selected_opt, next_opt) = select_option_state(&spec.options, selected_id);
                // In the bar only a select shows what is chosen, as on the Mac.
                let named = interaction.bar.is_some() && !is_select;
                let display_label = selected_opt
                    .filter(|_| !named)
                    .map(|o| o.label.clone())
                    .or_else(|| spec.label.clone())
                    .or_else(|| (named && spec.icon.is_some()).then(String::new))
                    .unwrap_or_else(|| a11y_label.clone());
                let trail = if is_select {
                    "chevron.up.chevron.down"
                } else {
                    "chevron.down"
                };
                let mut btn = self
                    .button_with_resolved(
                        el_id.clone(),
                        display_label,
                        Button::Neutral,
                        spec.icon.as_deref(),
                        Some(trail),
                        &resolved,
                    )
                    .role(Role::Button)
                    .aria_label(a11y_label);
                if let Some(tip) = &spec.tooltip {
                    btn = btn.tooltip(self.tooltip(tip.clone()));
                }
                btn = btn.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                if resolved.disabled {
                    self.disabled(btn).into_any_element()
                } else if let Some(bar) = &interaction.bar {
                    let open = bar.open.clone();
                    interaction
                        .take(btn, &el_id, resolved.radius)
                        .on_click(move |_, window, cx| open(&el_id, window, cx))
                        .into_any_element()
                } else if is_select && let Some(next_opt) = next_opt {
                    let next_id = next_opt.id.clone();
                    let next_cmd = safe_component_command(
                        next_opt.command.as_deref().or(spec.command.as_deref()),
                    );
                    if next_cmd.is_some()
                        || (state_key.is_some() && interaction.on_value_change.is_some())
                    {
                        let on_cmd = interaction.on_command.clone();
                        let on_change = interaction.on_value_change.clone();
                        let key = state_key.clone();
                        let base_args = cmd_args;
                        btn = btn.on_click(move |_, _, _| {
                            let val = serde_json::json!(next_id);
                            if let (Some(k), Some(cb)) = (&key, &on_change) {
                                cb(k.clone(), val.clone());
                            }
                            if let Some(cmd) = &next_cmd {
                                let payload =
                                    merge_command_args_with_value(base_args.as_ref(), val);
                                on_cmd(cmd.clone(), Some(payload));
                            }
                        });
                    }
                    btn.into_any_element()
                } else {
                    let effective_cmd = safe_cmd.or_else(|| {
                        selected_opt.and_then(|o| safe_component_command(o.command.as_deref()))
                    });
                    if let Some(cmd) = effective_cmd {
                        let on_cmd = interaction.on_command.clone();
                        btn = btn.on_click(move |_, _, _| on_cmd(cmd.clone(), cmd_args.clone()));
                    }
                    btn.into_any_element()
                }
            }
            UiComponentKind::Label => {
                let text = live_value
                    .and_then(|v| v.as_str())
                    .or(spec.label.as_deref())
                    .unwrap_or("")
                    .to_owned();
                let role = if spec.variant.as_deref() == Some("subtle") {
                    Text::Caption
                } else {
                    Text::Label
                };
                let mut d = div()
                    .flex()
                    .items_center()
                    .gap(px(t.space.xs))
                    .text_role(t, role)
                    .text_color(rgb(if spec.variant.as_deref() == Some("subtle") {
                        c.muted
                    } else {
                        c.text
                    }))
                    .children(spec.icon.as_deref().map(|sym| {
                        self.symbol(
                            sym,
                            m.symbol_inline,
                            Weight::Medium,
                            resolved.text_color.unwrap_or(c.secondary),
                        )
                    }))
                    .child(text);
                d = apply_resolved_box(d, &resolved.with_stock_radius(0.));
                let mut d = d.id(el_id).aria_label(a11y_label);
                if let Some(tip) = &spec.tooltip {
                    d = d.tooltip(self.tooltip(tip.clone()));
                }
                d.into_any_element()
            }
            UiComponentKind::Badge => {
                let text = live_value
                    .and_then(|v| v.as_str())
                    .or(spec.label.as_deref())
                    .unwrap_or("")
                    .to_owned();
                let mut d = div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(t.space.hair))
                    .px(px(t.space.sm))
                    .py(px(2.))
                    .rounded(px(m.control_radius))
                    .bg(rgb(c.selected_fill))
                    .text_color(rgb(c.accent))
                    .text_size(px(t.typography.minimum))
                    .font_weight(FontWeight::MEDIUM)
                    .children(spec.icon.as_deref().map(|sym| {
                        self.symbol(
                            sym,
                            m.symbol_inline - 2.,
                            Weight::Medium,
                            resolved.text_color.unwrap_or(c.accent),
                        )
                    }))
                    .child(text);
                d = apply_resolved_box(d, &resolved);
                let mut d = d.id(el_id).aria_label(a11y_label);
                if let Some(tip) = &spec.tooltip {
                    d = d.tooltip(self.tooltip(tip.clone()));
                }
                d.into_any_element()
            }
            UiComponentKind::Icon => {
                let sym = spec.icon.as_deref().unwrap_or("circle");
                let size = resolved.font_size.unwrap_or(m.symbol_panel);
                let color = resolved.text_color.unwrap_or(c.secondary);
                let mut d = div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(self.symbol(sym, size, Weight::Medium, color));
                d = apply_resolved_box(d, &resolved);
                let mut d = d.id(el_id).aria_label(a11y_label);
                if let Some(tip) = &spec.tooltip {
                    d = d.tooltip(self.tooltip(tip.clone()));
                }
                d.into_any_element()
            }
            UiComponentKind::Progress => {
                let val = live_value.and_then(|v| v.as_f64()).map(|v| v as f32);
                let mut d = div()
                    .flex_1()
                    .min_w(px(48.))
                    .child(self.progress(val));
                d = apply_resolved_box(d, &resolved.with_stock_radius(m.control_radius));
                let mut d = d.id(el_id).aria_label(a11y_label);
                if let Some(tip) = &spec.tooltip {
                    d = d.tooltip(self.tooltip(tip.clone()));
                }
                d.into_any_element()
            }
            _ => unreachable!("a container"),
        }
    }
}

/// The style class a component of this kind answers to, drawn in a panel and
/// as an AppKit control in the toolbar. The two differ for containers and
/// toggles, and saved styles count on it.
pub(crate) fn component_class(kind: UiComponentKind) -> (&'static str, &'static str) {
    match kind {
        UiComponentKind::Row
        | UiComponentKind::Column
        | UiComponentKind::Stack
        | UiComponentKind::Group => ("", "card"),
        UiComponentKind::Divider | UiComponentKind::Spacer => ("", ""),
        UiComponentKind::Card | UiComponentKind::Glass => ("card", "card"),
        UiComponentKind::Section => ("disclosure", "card"),
        UiComponentKind::Button => ("button", "button"),
        UiComponentKind::Toggle => ("button", "toggle"),
        UiComponentKind::IconButton => ("iconButton", "iconButton"),
        UiComponentKind::Segmented => ("segmented", "segmented"),
        UiComponentKind::Switch => ("switch", "switch"),
        UiComponentKind::Checkbox => ("checkbox", "checkbox"),
        UiComponentKind::Slider => ("slider", "slider"),
        UiComponentKind::Input => ("input", "input"),
        UiComponentKind::Select => ("select", "select"),
        UiComponentKind::MenuButton => ("menuButton", "menuButton"),
        UiComponentKind::TabBar => ("tabBar", "tabBar"),
        UiComponentKind::Label => ("label", "label"),
        UiComponentKind::Badge => ("badge", "badge"),
        UiComponentKind::Icon => ("icon", "icon"),
        UiComponentKind::Progress => ("progress", ""),
    }
}

/// What a component shows now: its live value, or the one it is written with.
fn live_component_value<'a>(spec: &'a UiComponentSpec, state: &'a serde_json::Value) -> Option<&'a serde_json::Value> {
    (spec.state_key.is_some() || spec.kind.is_interactive())
        .then(|| lookup_state_value(state, &effective_component_state_key(spec)?))
        .flatten()
        .or(spec.value.as_ref())
}

fn lookup_state_value<'a>(state: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if let Some(v) = state.get(key) {
        return Some(v);
    }
    key.split('.').try_fold(state, |cur, seg| cur.get(seg))
}

fn safe_component_command(cmd: Option<&str>) -> Option<String> {
    let trimmed = cmd?.trim();
    if trimmed.is_empty() || is_protected_command(trimmed).is_some() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Returns the non-protected state key for a [`UiComponentSpec`] (`state_key`
/// when present, otherwise `spec.id`). Returns `None` if protected or empty.
pub fn effective_component_state_key(spec: &UiComponentSpec) -> Option<String> {
    if let Some(raw) = spec.state_key.as_deref() {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && is_protected_ui_target(trimmed).is_none()
            && is_protected_command(trimmed).is_none()
        {
            return Some(trimmed.to_owned());
        }
        return None;
    }
    let id = spec.id.trim();
    if !id.is_empty()
        && is_protected_ui_target(id).is_none()
        && is_protected_command(id).is_none()
    {
        Some(id.to_owned())
    } else {
        None
    }
}

/// Merges live mounted-component interactive overrides on top of `base` editor
/// state JSON, skipping any protected UI target or command keys.
pub fn merge_component_state(
    base: &serde_json::Value,
    overrides: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Value {
    if overrides.is_empty() {
        return base.clone();
    }
    let mut map = match base {
        serde_json::Value::Object(obj) => obj.clone(),
        _ => serde_json::Map::new(),
    };
    for (k, v) in overrides {
        if is_protected_ui_target(k).is_some() || is_protected_command(k).is_some() {
            continue;
        }
        map.insert(k.clone(), v.clone());
    }
    serde_json::Value::Object(map)
}

/// Merges a live interactive `value` into optional `command_args` JSON.
pub fn merge_command_args_with_value(
    base: Option<&serde_json::Value>,
    value: serde_json::Value,
) -> serde_json::Value {
    match base {
        Some(serde_json::Value::Object(map)) => {
            let mut next = map.clone();
            next.insert("value".into(), value);
            serde_json::Value::Object(next)
        }
        Some(serde_json::Value::Array(arr)) => {
            let mut next = arr.clone();
            next.push(value);
            serde_json::Value::Array(next)
        }
        _ => serde_json::json!({ "value": value }),
    }
}

fn merge_command_args_with_checked(
    base: Option<&serde_json::Value>,
    checked: bool,
) -> serde_json::Value {
    let val = serde_json::Value::Bool(checked);
    match base {
        Some(serde_json::Value::Object(map)) => {
            let mut next = map.clone();
            next.insert("checked".into(), val.clone());
            next.insert("value".into(), val);
            serde_json::Value::Object(next)
        }
        _ => serde_json::json!({ "checked": checked, "value": checked }),
    }
}

/// Parses optional `{ min, max, step, value }` from `spec_value` (or
/// `live_value`), falling back to normalized `0.0..=1.0`, and resolves the
/// clamped current value.
pub fn parse_slider_spec_range(
    spec_value: Option<&serde_json::Value>,
    live_value: Option<&serde_json::Value>,
) -> SliderSpecRange {
    let range_obj = spec_value
        .and_then(|v| v.as_object())
        .or_else(|| live_value.and_then(|v| v.as_object()));
    let (min, max, step, default_value) = if let Some(obj) = range_obj {
        let min = obj
            .get("min")
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
            .unwrap_or(0.0);
        let raw_max = obj
            .get("max")
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
            .unwrap_or(1.0);
        let max = if raw_max > min { raw_max } else { min + 1.0 };
        let step = obj
            .get("step")
            .and_then(|v| v.as_f64())
            .filter(|s| s.is_finite() && *s > 0.0);
        let default_val = obj
            .get("value")
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
            .unwrap_or((min + max) * 0.5);
        (min, max, step, default_val)
    } else {
        let default_val = spec_value
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite())
            .unwrap_or(0.5);
        (0.0, 1.0, None, default_val)
    };
    let current = live_value
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.get("value").and_then(|inner| inner.as_f64()))
        })
        .filter(|v| v.is_finite())
        .unwrap_or(default_value)
        .clamp(min, max);
    SliderSpecRange {
        min,
        max,
        step,
        value: current,
    }
}

/// Converts a [`SliderSpecRange`] current value to normalized `0.0..=1.0`.
pub fn slider_normalized_value(range: SliderSpecRange) -> f32 {
    let span = range.max - range.min;
    if span <= 0.0 || !span.is_finite() {
        return 0.0;
    }
    ((range.value - range.min) / span).clamp(0.0, 1.0) as f32
}

/// Maps a normalized `0.0..=1.0` pointer ratio into `[min, max]`, snapping to
/// `step` when positive.
pub fn slider_value_from_norm(min: f64, max: f64, step: Option<f64>, norm: f64) -> f64 {
    let norm = if norm.is_finite() {
        norm.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let max = if max > min && max.is_finite() && min.is_finite() {
        max
    } else {
        min + 1.0
    };
    let raw = min + norm * (max - min);
    let stepped = match step {
        Some(s) if s.is_finite() && s > 0.0 => {
            let steps = ((raw - min) / s).round();
            let snapped = min + steps * s;
            let clean = (snapped * 1_000_000_000.0).round() / 1_000_000_000.0;
            if s >= 1e-6 && (clean - snapped).abs() < 1e-12 {
                clean
            } else {
                snapped
            }
        }
        _ => raw,
    };
    stepped.clamp(min, max)
}

fn select_option_state<'a>(
    options: &'a [pm_design::UiComponentOption],
    selected_id: Option<&str>,
) -> (
    Option<&'a pm_design::UiComponentOption>,
    Option<&'a pm_design::UiComponentOption>,
) {
    let valid: Vec<&pm_design::UiComponentOption> = options
        .iter()
        .filter(|o| {
            is_protected_ui_target(&o.id).is_none() && is_protected_command(&o.id).is_none()
        })
        .collect();
    if valid.is_empty() {
        return (None, None);
    }
    let current_idx = selected_id
        .and_then(|sid| valid.iter().position(|o| o.id == sid))
        .or_else(|| valid.iter().position(|o| o.active == Some(true)))
        .unwrap_or(0);
    let current = valid[current_idx];
    let next = valid[(current_idx + 1) % valid.len()];
    (Some(current), Some(next))
}

fn attach_boolean_toggle_click(
    el: Stateful<Div>,
    next: bool,
    state_key: Option<String>,
    safe_cmd: Option<String>,
    cmd_args: Option<serde_json::Value>,
    interaction: &ComponentInteraction,
) -> Stateful<Div> {
    if safe_cmd.is_none() && (state_key.is_none() || interaction.on_value_change.is_none()) {
        return el;
    }
    let on_cmd = interaction.on_command.clone();
    let (on_change, in_bar) = (interaction.on_value_change.clone(), interaction.bar.is_some());
    el.on_click(move |_, _, _| {
        if let (Some(k), Some(cb)) = (&state_key, &on_change) {
            cb(k.clone(), serde_json::json!(next));
        }
        if let Some(c) = &safe_cmd {
            // In the bar, as in the Mac's, it runs as it is written.
            let payload = match in_bar {
                true => cmd_args.clone(),
                false => Some(merge_command_args_with_checked(cmd_args.as_ref(), next)),
            };
            on_cmd(c.clone(), payload);
        }
    })
}

struct Tip {
    text: SharedString,
    tokens: Tokens,
    controls: ControlStyleRegistry,
}
impl Render for Tip {
    fn render(&mut self, _window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // A menu that is open has said it already. The Mac's own menus take
        // the pointer, and the tip goes with it.
        #[cfg(not(target_os = "macos"))]
        if crate::native::popup::is_open(_window) {
            return div();
        }
        let t = &self.tokens;
        let resolved = self
            .controls
            .resolve(t, "popover", "popover", "kit.tooltip")
            .with_stock_radius(t.radius.sm);
        let bubble = div()
            .px(px(t.space.md))
            .py(px(t.space.xs))
            .rounded(px(t.radius.sm))
            .bg(rgb(t.colors.floating))
            .elevated(t, Elevation::Menu)
            .text_role(t, Text::Caption)
            .text_color(rgb(t.colors.text))
            .font_family(pm_design::TEXT_FONT)
            .child(self.text.clone());
        let bubble = apply_resolved_box(bubble, &resolved);
        // GPUI anchors a tooltip at the pointer: sit just below it.
        div().pt(px(t.space.md)).pl(px(t.space.xs)).child(bubble)
    }
}
/// A tooltip builder naming a control's action.
/// A page's bar, `value` (0–1) of it done.
pub fn progress_bar(t: &Tokens, value: f32) -> Div {
    div()
        .h(px(t.metrics.inner_radius))
        .w_full()
        .rounded(px(t.metrics.inner_radius / 2.))
        .overflow_hidden()
        .bg(rgb(t.look_ink(Slot::ProgressTrack, Host::V4).rgb))
        .child(div().h_full().w(relative(value)).bg(rgb(t.look_ink(Slot::ProgressFill, Host::V4).rgb)))
}
pub fn tooltip(
    t: &Tokens,
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let (tokens, text) = (t.clone(), text.into());
    move |_, cx| {
        cx.new(|_| Tip {
            text: text.clone(),
            tokens: tokens.clone(),
            controls: ControlStyleRegistry::default(),
        })
        .into()
    }
}
/// A tooltip builder naming a control's action, respecting `ControlStyleRegistry`.
pub fn tooltip_with_controls(
    t: &Tokens,
    controls: &ControlStyleRegistry,
    text: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let (tokens, controls, text) = (t.clone(), controls.clone(), text.into());
    move |_, cx| {
        cx.new(|_| Tip {
            text: text.clone(),
            tokens: tokens.clone(),
            controls: controls.clone(),
        })
        .into()
    }
}
impl Kit {
    /// The number at `key` heading for `target` on `preset`, as it is now.
    /// `None` places it at once (a layout change rather than a move).
    pub fn animate(&self, key: u64, target: f32, preset: Option<Preset>) -> f32 {
        animate(
            &self.values,
            key,
            target,
            preset.map_or(pm_design::motion::Spring::SNAP, |p| self.t.spring(p)),
        )
    }
    /// Keeps frames coming while any [`Kit::animate`] value still moves. A view
    /// that animates values puts one of these in its tree.
    pub fn settle(&self) -> impl IntoElement + use<> {
        let values = self.values.clone();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                if values.borrow().values().any(Animated::moving) {
                    window.request_animation_frame();
                }
            },
        )
        .absolute()
        .size(px(0.))
    }
}
impl Kit {
    /// A control that cannot be used now: dimmed, with its events left off
    /// by the caller.
    pub fn disabled<E: Styled>(&self, element: E) -> E {
        element.opacity(0.45)
    }
}
/// Development builds: Home shows the kit gallery instead of the projects
/// (`--open reviewKit`).
#[cfg(debug_assertions)]
pub static GALLERY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Tabular figures for counts, sizes and times.
pub fn tabular() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}

/// Shared empty-state anatomy for callers without a frame's Kit.
pub fn empty_state(t: &Tokens, symbol: &str, title: &str, detail: &str) -> Div {
    empty_state_at_scale(t, 2., symbol, title, detail)
}
fn empty_symbol(scale: f32, name: &str, points: f32, weight: Weight, color: u32) -> AnyElement {
    match rasterize(name, points, weight, color, scale) {
        Some(image) => img(ImageSource::Render(image))
            .flex_none()
            .size(px(points))
            .into_any_element(),
        None => div().size(px(points)).into_any_element(),
    }
}
fn empty_state_at_scale(t: &Tokens, scale: f32, symbol: &str, title: &str, detail: &str) -> Div {
    let c = &t.colors;
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(t.space.xs))
        .child(div().mb(px(t.space.md)).child(empty_symbol(
            scale,
            symbol,
            28.,
            Weight::Regular,
            c.faint,
        )))
        .child(
            div()
                .text_role(t, Text::Heading)
                .text_color(rgb(c.text))
                .child(title.to_string()),
        )
        .child(
            div()
                .max_w(px(t.metrics.sheet_width - 2. * t.metrics.sheet_inset))
                .text_center()
                .text_role(t, Text::Reading)
                .text_color(rgb(c.muted))
                .child(detail.to_string()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ::core::prelude::v1::test;
    use pm_design::{UiComponentKind, UiComponentOption, UiComponentSpec};

    #[test]
    fn glass_has_a_clipped_backdrop_and_an_opaque_accessibility_fallback() {
        for reduced in [false, true] {
            let tokens = Tokens::new(pm_design::Scheme::Dark, pm_design::Accessibility {
                reduce_transparency: reduced, ..Default::default()
            });
            let mut style = ResolvedControlStyle::unmodified(&tokens);
            style.default_material(ControlMaterial::LiquidGlass, &tokens);
            let raised = StyleRefinement::default().shadow_sm();
            let shadows = raised.box_shadow.clone().unwrap();
            let sheet = apply_resolved_box(raised, &style);
            let painted = sheet.box_shadow.as_ref().unwrap();
            assert!(painted.starts_with(&shadows));
            assert_eq!(painted.len(), shadows.len() + if reduced { 0 } else { 2 });
            assert!(sheet.background.is_some());
            assert_eq!(sheet.backdrop_filter.is_some(), !reduced);
            if reduced {
                assert_eq!(style.material, ControlMaterial::Solid);
                assert_eq!(style.fill, Some(tokens.colors.floating));
            }
            style.material = ControlMaterial::Flat;
            style.default_material(ControlMaterial::LiquidGlass, &tokens);
            assert!(apply_resolved_box(StyleRefinement::default(), &style).backdrop_filter.is_none());
        }
    }

    fn test_spec(id: &str, kind: UiComponentKind) -> UiComponentSpec {
        UiComponentSpec {
            id: id.to_owned(),
            kind,
            label: None,
            icon: None,
            tooltip: None,
            accessibility_label: None,
            command: None,
            command_args: None,
            state_key: None,
            value: None,
            options: Vec::new(),
            variant: None,
            style: None,
            children: Vec::new(),
        }
    }

    fn test_option(id: &str, label: &str, active: Option<bool>) -> UiComponentOption {
        UiComponentOption {
            id: id.to_owned(),
            label: label.to_owned(),
            icon: None,
            tooltip: None,
            command: None,
            shortcut: None,
            active,
        }
    }

    #[test]
    fn slider_range_and_step_math() {
        let default_range = parse_slider_spec_range(None, None);
        assert_eq!(default_range.min, 0.0);
        assert_eq!(default_range.max, 1.0);
        assert_eq!(default_range.step, None);
        assert_eq!(default_range.value, 0.5);
        assert!((slider_normalized_value(default_range) - 0.5).abs() < 1e-6);

        let spec_obj = serde_json::json!({
            "min": -10.0,
            "max": 10.0,
            "step": 2.5,
            "value": 0.0
        });
        let live_num = serde_json::json!(5.0);
        let range = parse_slider_spec_range(Some(&spec_obj), Some(&live_num));
        assert_eq!(range.min, -10.0);
        assert_eq!(range.max, 10.0);
        assert_eq!(range.step, Some(2.5));
        assert_eq!(range.value, 5.0);
        assert!((slider_normalized_value(range) - 0.75).abs() < 1e-6);

        assert_eq!(slider_value_from_norm(0.0, 100.0, Some(5.0), 0.24), 25.0);
        assert_eq!(slider_value_from_norm(0.0, 100.0, Some(5.0), -0.5), 0.0);
        assert_eq!(slider_value_from_norm(0.0, 100.0, Some(5.0), 1.5), 100.0);
        assert_eq!(slider_value_from_norm(0.0, 1.0, Some(0.1), 0.31), 0.3);

        let invalid_bounds = serde_json::json!({ "min": 5.0, "max": 2.0, "value": 9.0 });
        let fallback = parse_slider_spec_range(Some(&invalid_bounds), None);
        assert_eq!(fallback.min, 5.0);
        assert_eq!(fallback.max, 6.0);
        assert_eq!(fallback.value, 6.0);
    }

    #[test]
    fn merge_component_state_filters_protected_keys() {
        let base = serde_json::json!({
            "tool": "toolSelect",
            "status": "Ready"
        });
        let mut overrides = serde_json::Map::new();
        overrides.insert("gain".into(), serde_json::json!(0.8));
        overrides.insert("settings.theme".into(), serde_json::json!("dark"));
        overrides.insert("auth.token".into(), serde_json::json!("bad"));
        overrides.insert("chrome.trafficLights".into(), serde_json::json!(false));

        let merged = merge_component_state(&base, &overrides);
        assert_eq!(merged.get("tool"), Some(&serde_json::json!("toolSelect")));
        assert_eq!(merged.get("gain"), Some(&serde_json::json!(0.8)));
        assert_eq!(merged.get("settings.theme"), None);
        assert_eq!(merged.get("auth.token"), None);
        assert_eq!(merged.get("chrome.trafficLights"), None);
    }

    #[test]
    fn safe_component_command_and_state_key_filtering() {
        assert_eq!(
            safe_component_command(Some(" playback.toggle ")),
            Some("playback.toggle".to_owned())
        );
        assert_eq!(safe_component_command(Some("   ")), None);
        assert_eq!(safe_component_command(Some("app:openSettings")), None);
        assert_eq!(safe_component_command(Some("settings.open")), None);
        assert_eq!(safe_component_command(Some("auth.login")), None);

        let mut s1 = test_spec("mySlider", UiComponentKind::Slider);
        assert_eq!(effective_component_state_key(&s1).as_deref(), Some("mySlider"));
        s1.state_key = Some("effect.gain".into());
        assert_eq!(
            effective_component_state_key(&s1).as_deref(),
            Some("effect.gain")
        );
        s1.state_key = Some("settings.audio".into());
        assert_eq!(effective_component_state_key(&s1), None);

        let s2 = test_spec("settingsPanel", UiComponentKind::Input);
        assert_eq!(effective_component_state_key(&s2), None);
    }

    #[test]
    fn merge_command_args_and_select_cycling() {
        assert_eq!(
            merge_command_args_with_value(None, serde_json::json!(0.4)),
            serde_json::json!({ "value": 0.4 })
        );
        let base = serde_json::json!({ "track": "v1" });
        assert_eq!(
            merge_command_args_with_value(Some(&base), serde_json::json!("hello")),
            serde_json::json!({ "track": "v1", "value": "hello" })
        );
        assert_eq!(
            merge_command_args_with_checked(Some(&base), true),
            serde_json::json!({ "track": "v1", "checked": true, "value": true })
        );

        let options = vec![
            test_option("fit", "Fit", Some(true)),
            test_option("settings.secret", "Settings", None),
            test_option("100", "100%", None),
            test_option("200", "200%", None),
        ];
        let (cur, next) = select_option_state(&options, None);
        assert_eq!(cur.map(|o| o.id.as_str()), Some("fit"));
        assert_eq!(next.map(|o| o.id.as_str()), Some("100"));

        let (cur2, next2) = select_option_state(&options, Some("200"));
        assert_eq!(cur2.map(|o| o.id.as_str()), Some("200"));
        assert_eq!(next2.map(|o| o.id.as_str()), Some("fit"));
    }
}
