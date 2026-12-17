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
    ControlShape, ControlStyle, ControlStyleRegistry, Elevation, ResolvedControlStyle, Text, Tokens,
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
/// A stable key for a control's animated state.
pub fn key(name: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish()
}
/// The GPUI shadows of an elevation.
pub fn shadows(t: &Tokens, elevation: Elevation) -> Vec<BoxShadow> {
    t.elevation(elevation)
        .into_iter()
        .map(|s| BoxShadow {
            color: ink(s.color, s.alpha).into(),
            offset: point(px(0.), px(s.y)),
            blur_radius: px(s.blur),
            spread_radius: px(s.spread),
            inset: s.inset,
        })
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
            me = me.font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])));
        }
        me
    }
    fn elevated(self, t: &Tokens, elevation: Elevation) -> Self {
        self.shadow(shadows(t, elevation))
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
/// A segment or tab: a symbol (with its accessibility label) or a title.
#[derive(Clone, Copy, Debug)]
pub enum Item<'a> {
    Symbol(&'a str, &'a str),
    Title(&'a str),
}
/// Reports a control (by key) hovered or left.
type Hover = Rc<dyn Fn(u64, bool, &mut App)>;

/// Returns `true` when `controls` explicitly sets `radius` or `shape` on any
/// layer matching `(class, surface, id)`.
pub fn has_explicit_radius(
    controls: &ControlStyleRegistry,
    class: &str,
    surface: &str,
    id: &str,
) -> bool {
    if controls.is_empty() {
        return false;
    }
    let has = |s: &ControlStyle| s.radius.is_some() || s.shape.is_some();
    has(&controls.global)
        || (!class.is_empty() && controls.classes.get(class).is_some_and(has))
        || (!surface.is_empty() && controls.surfaces.get(surface).is_some_and(has))
        || (!id.is_empty()
            && controls.controls.iter().any(|(pat, s)| {
                has(s)
                    && (pat == id
                        || pat
                            .strip_suffix('*')
                            .is_some_and(|pref| id.starts_with(pref)))
            }))
}

/// Applies resolved control style properties (`radius`, `fill`, `textColor`,
/// `border`, `height`, `padding`, `gap`, `opacity`, `shadow: false`) to a GPUI
/// `Styled` element when `resolved.has_override` is `true`.
pub fn apply_resolved_box<E: Styled>(mut d: E, resolved: &ResolvedControlStyle) -> E {
    if !resolved.has_override {
        return d;
    }
    if resolved.hidden {
        d = d.hidden();
    }
    d = d.rounded(px(resolved.radius));
    let effective_fill = if resolved.disabled {
        resolved.disabled_fill.or(resolved.fill)
    } else {
        resolved.fill
    };
    if let Some(fill) = effective_fill {
        if resolved.material.is_glass()
            && let Some(alpha) = resolved.glass_opacity
        {
            d = d.bg(ink(fill, alpha));
        } else {
            d = d.bg(rgb(fill));
        }
    } else if resolved.material.is_glass()
        && let Some(tint) = resolved.glass_tint
    {
        d = d.bg(ink(tint, resolved.glass_opacity.unwrap_or(0.68)));
    }
    let effective_text = if resolved.disabled {
        resolved.muted_text_color.or(resolved.text_color)
    } else {
        resolved.text_color
    };
    if let Some(text) = effective_text {
        d = d.text_color(rgb(text));
    }
    if let Some(bc) = resolved.border_color {
        let bw = if resolved.border_width > 0.0 {
            resolved.border_width
        } else {
            1.0
        };
        d = d.border(px(bw)).border_color(rgb(bc));
    } else if resolved.border_width > 0.0 {
        d = d.border(px(resolved.border_width));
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
    if resolved.opacity < 1.0 {
        d = d.opacity(resolved.opacity);
    }
    if resolved.shadow == Some(false) {
        d = d.shadow_none();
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

fn merge_resolved_style(
    resolved: &mut ResolvedControlStyle,
    patch: &ControlStyle,
    tokens: &Tokens,
) {
    if patch.is_empty() {
        return;
    }
    resolved.has_override = true;
    if let Some(material) = patch.material {
        resolved.material = material.resolve_with_accessibility(tokens.accessibility.reduce_transparency);
    }
    if let Some(shape) = patch.shape {
        resolved.shape = shape;
    }
    if let Some(height) = patch.height {
        resolved.height = Some(height);
    }
    if let Some(radius) = patch.radius {
        resolved.radius = radius;
    } else if patch.shape.is_some() {
        let effective_h = resolved.height.unwrap_or(tokens.metrics.control);
        resolved.radius = match resolved.shape {
            ControlShape::Square => 0.0,
            ControlShape::Capsule | ControlShape::Pill => effective_h * 0.5,
            ControlShape::Rounded | ControlShape::Auto => tokens.metrics.control_radius,
        };
    }
    if patch.fill.is_some() {
        resolved.fill = patch.fill;
    }
    if patch.hover_fill.is_some() {
        resolved.hover_fill = patch.hover_fill;
    }
    if patch.active_fill.is_some() {
        resolved.active_fill = patch.active_fill;
    }
    if patch.selected_fill.is_some() {
        resolved.selected_fill = patch.selected_fill;
    }
    if patch.disabled_fill.is_some() {
        resolved.disabled_fill = patch.disabled_fill;
    }
    if patch.text_color.is_some() {
        resolved.text_color = patch.text_color;
    }
    if patch.active_text_color.is_some() {
        resolved.active_text_color = patch.active_text_color;
    }
    if patch.muted_text_color.is_some() {
        resolved.muted_text_color = patch.muted_text_color;
    }
    if patch.border_color.is_some() {
        resolved.border_color = patch.border_color;
    }
    if let Some(bw) = patch.border_width {
        resolved.border_width = if tokens.accessibility.increase_contrast {
            bw.max(tokens.metrics.border.max(1.0))
        } else {
            bw
        };
    } else if patch.border_color.is_some() && resolved.border_width <= 0.0 {
        resolved.border_width = tokens.metrics.border.max(1.0);
    }
    if patch.accent.is_some() {
        resolved.accent = patch.accent;
    }
    if patch.glass_tint.is_some() {
        resolved.glass_tint = patch.glass_tint;
    }
    if patch.glass_opacity.is_some() {
        resolved.glass_opacity = patch.glass_opacity;
    }
    if let Some(op) = patch.opacity {
        resolved.opacity = op;
    }
    if patch.shadow.is_some() {
        resolved.shadow = patch.shadow;
    }
    if patch.padding_x.is_some() {
        resolved.padding_x = patch.padding_x;
    }
    if patch.padding_y.is_some() {
        resolved.padding_y = patch.padding_y;
    }
    if patch.gap.is_some() {
        resolved.gap = patch.gap;
    }
    if patch.font_size.is_some() {
        resolved.font_size = patch.font_size;
    }
    if patch.font_weight.is_some() {
        resolved.font_weight = patch.font_weight;
    }
    if patch.variant.is_some() {
        resolved.variant = patch.variant.clone();
    }
    if let Some(hidden) = patch.hidden {
        resolved.hidden = hidden;
    }
    if let Some(disabled) = patch.disabled {
        resolved.disabled = disabled;
    }
}

/// One frame's control builder over a view's tokens and motion.
pub struct Kit {
    pub t: Tokens,
    pub controls: ControlStyleRegistry,
    scale: f32,
    washes: HashMap<u64, f32>,
    values: Rc<RefCell<HashMap<u64, Animated<1>>>>,
    hover: Hover,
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
            hover: Rc::new(move |key, hovered, cx| {
                let _ = weak.update(cx, |view, cx| {
                    access(view).hovers.hover(key, hovered, &tokens);
                    cx.notify();
                });
            }),
        }
    }
    /// Attaches a [`ControlStyleRegistry`] override set for this frame.
    pub fn with_controls(mut self, controls: &ControlStyleRegistry) -> Self {
        self.controls = controls.clone();
        self
    }
    /// Resolves `(class, surface, id)` against the attached [`ControlStyleRegistry`].
    pub fn resolve(&self, class: &str, surface: &str, id: &str) -> ResolvedControlStyle {
        if self.controls.is_empty() {
            return ResolvedControlStyle::unmodified(&self.t);
        }
        self.controls.resolve(&self.t, class, surface, id)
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
        if self.controls.is_empty() {
            return ResolvedControlStyle::unmodified(&self.t);
        }
        if is_protected_ui_target(element_id).is_some()
            || is_protected_ui_target(kit_id).is_some()
            || is_protected_ui_target(surface).is_some()
            || is_protected_ui_target(class).is_some()
        {
            return ResolvedControlStyle::unmodified(&self.t);
        }
        if !element_id.is_empty() && self.has_control_match(element_id) {
            self.controls.resolve(&self.t, class, surface, element_id)
        } else {
            self.controls.resolve(&self.t, class, surface, kit_id)
        }
    }
    fn resolve_menu(&self) -> (ResolvedControlStyle, bool) {
        if self.controls.is_empty() {
            return (ResolvedControlStyle::unmodified(&self.t), false);
        }
        let mut resolved = self.resolve("menu", "popover", "kit.menu");
        if let Some(menu_surf) = self.controls.surfaces.get("menu") {
            merge_resolved_style(&mut resolved, menu_surf, &self.t);
        }
        let explicit_radius = has_explicit_radius(&self.controls, "menu", "popover", "kit.menu")
            || self
                .controls
                .surfaces
                .get("menu")
                .is_some_and(|s| s.radius.is_some() || s.shape.is_some());
        (resolved, explicit_radius)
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
            .on_hover(move |hovered, _, cx| hover(key, *hovered, cx))
    }
    /// How far the hover on `key` has come: 0 at rest, 1 under the pointer,
    /// on the wash's springs (fast in, slow out).
    pub fn hovered(&self, key: u64) -> f32 {
        self.washes.get(&key).copied().unwrap_or(0.)
    }
    /// Follows the pointer over `d` for `hovered`, drawing nothing itself.
    pub fn track_hover(&self, d: Stateful<Div>, key: u64) -> Stateful<Div> {
        let hover = self.hover.clone();
        d.on_hover(move |hovered, _, cx| hover(key, *hovered, cx))
    }
    /// A control the keyboard can reach. It draws no focus ring: owner
    /// decision (2026-11-14), a ring after a click read as a glitch, and
    /// buttons and toggles show no ring at all; fields keep their caret.
    fn focusable(&self, d: Stateful<Div>) -> Stateful<Div> {
        d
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
    pub(crate) fn message_toast(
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
            .p(px(t.space.md))
            .bg(rgb(t.colors.floating))
            .text_color(rgb(t.colors.text))
            .text_role(t, Text::Label)
            .corner(t, t.radius.lg)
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
        let (t, id, label) = (&self.t, id.into(), label.into());
        let (c, m) = (&t.colors, &t.metrics);
        let k = key(&id);
        let default_fg = match kind {
            Button::Primary => c.selected_text,
            Button::Neutral => c.text,
            Button::Quiet => c.secondary,
            Button::Destructive => c.danger,
        };
        let fg = if resolved.has_override {
            if resolved.disabled {
                resolved.muted_text_color.or(resolved.text_color).unwrap_or(default_fg)
            } else {
                resolved.text_color.unwrap_or(default_fg)
            }
        } else {
            default_fg
        };
        let pressed = t.translucency.pressed;
        let d = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(t.space.xs))
            .h(px(m.control))
            .px(px(if kind == Button::Quiet {
                t.space.md
            } else {
                t.space.lg
            }))
            .rounded(px(m.control_radius))
            .text_role(t, Text::Label)
            .text_color(rgb(fg))
            .role(Role::Button)
            .aria_label(label.clone())
            .children(lead.map(|s| self.symbol(s, m.symbol_inline, Weight::Medium, fg)))
            .child(label)
            .children(trail.map(|s| {
                self.symbol(
                    s,
                    m.symbol_inline - 2.,
                    Weight::Medium,
                    if resolved.has_override {
                        resolved.muted_text_color.unwrap_or(c.muted)
                    } else {
                        c.muted
                    },
                )
            }));
        let d = match kind {
            Button::Primary => {
                let (accent, edge) = (c.accent, pm_design::mix(c.accent, 0x000000, 0.28));
                d.bg(rgb(accent))
                    .shadow(vec![
                        BoxShadow {
                            color: ink(0xffffff, 0.24).into(),
                            offset: point(px(0.), px(0.5)),
                            blur_radius: px(0.),
                            spread_radius: px(0.),
                            inset: true,
                        },
                        BoxShadow {
                            color: ink(edge, 0.9).into(),
                            offset: point(px(0.), px(0.)),
                            blur_radius: px(0.),
                            spread_radius: px(0.5),
                            inset: false,
                        },
                        BoxShadow {
                            color: ink(edge, 0.35).into(),
                            offset: point(px(0.), px(1.)),
                            blur_radius: px(2.),
                            spread_radius: px(0.),
                            inset: false,
                        },
                    ])
                    .active_style(move |s| s.bg(rgb(pm_design::mix(accent, 0x000000, 0.12))))
            }
            Button::Neutral | Button::Destructive => {
                let (raised, text) = (c.raised, c.text);
                d.bg(rgb(raised))
                    .elevated(t, Elevation::Raised)
                    .active_style(move |s| s.bg(rgb(pm_design::mix(raised, text, pressed))))
            }
            Button::Quiet => {
                let text = c.text;
                d.active_style(move |s| s.bg(ink(text, pressed)))
            }
        };
        let d = apply_resolved_interactive(d, resolved);
        let d = if resolved.has_override && resolved.hover_fill.is_some() {
            d
        } else {
            let wash_radius = if resolved.has_override {
                resolved.radius
            } else {
                m.control_radius
            };
            self.wash(d, k, wash_radius)
        };
        self.focusable(d)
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
            if resolved.has_override {
                resolved
                    .active_text_color
                    .or(resolved.text_color)
                    .unwrap_or(c.text)
            } else {
                c.text
            }
        } else if self.hovered(k) > 0.01 {
            hover_ink.unwrap_or(if resolved.has_override {
                resolved.text_color.unwrap_or(c.secondary)
            } else {
                c.secondary
            })
        } else if resolved.has_override {
            resolved
                .muted_text_color
                .or(resolved.text_color)
                .unwrap_or(c.secondary)
        } else {
            c.secondary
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
                d.bg(rgb(c.raised)).elevated(t, Elevation::Raised)
            })
            .when(!selected, |d| {
                d.active_style(move |s| s.bg(ink(text, pressed)))
            });
        let mut effective = resolved.clone();
        if selected && effective.has_override && effective.selected_fill.is_some() {
            effective.fill = effective.selected_fill;
        }
        let d = apply_resolved_interactive(d, &effective);
        let d = if selected || (effective.has_override && effective.hover_fill.is_some()) {
            d
        } else {
            let wash_radius = if effective.has_override {
                effective.radius
            } else {
                m.control_radius
            };
            self.wash(d, k, wash_radius)
        };
        self.focusable(d)
    }
    /// A search field: a soft fill with no edge, a magnifier, the native
    /// field, and a right-aligned shortcut hint.
    pub fn search(&self, field: Option<Entity<TextField>>, hint: Option<&str>) -> Div {
        let t = &self.t;
        let missing = field.is_none();
        let (c, m) = (&t.colors, &t.metrics);
        let mut resolved = self.resolve("input", "panel", "kit.search");
        if let Some(search_cls) = self.controls.classes.get("search") {
            merge_resolved_style(&mut resolved, search_cls, t);
        }
        let icon_color = if resolved.has_override {
            resolved
                .muted_text_color
                .or(resolved.text_color)
                .unwrap_or(c.muted)
        } else {
            c.muted
        };
        let d = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.sm))
            .h(px(m.control))
            .pl(px(t.space.md))
            .pr(px(t.space.md))
            .rounded(px(m.control_radius))
            .bg(ink(c.text, t.translucency.hover))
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
                                .text_color(rgb(if resolved.has_override {
                                    resolved.muted_text_color.unwrap_or(c.faint)
                                } else {
                                    c.faint
                                }))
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
    /// A header's shared face for the search and pull-down AppKit controls.
    pub fn header_well(&self, control: Entity<crate::native_control::NativeControl>) -> Div {
        let t = &self.t;
        let resolved = self.resolve("input", "panelHeader", "kit.headerWell");
        let d = div()
            .flex_none()
            .flex()
            .items_center()
            .h(px(t.metrics.control))
            .px(px(t.space.xs))
            .rounded(px(t.metrics.control_radius))
            .bg(ink(t.colors.text, t.translucency.hover))
            .child(control);
        apply_resolved_box(d, &resolved)
    }
    /// The drawn switch, for places a real view per control cannot work (a
    /// long scrolling list). Everywhere else host the real `NSSwitch`
    /// (`native_control::Kind::Switch`). It keeps the system switch's shape on
    /// macOS 26 (54×28 at regular size: a wide capsule knob in a capsule
    /// track) at the small size, and its knob slides on the layout spring.
    pub fn switch(&self, id: impl Into<SharedString>, on: bool) -> Stateful<Div> {
        let (t, id) = (&self.t, id.into());
        let c = &t.colors;
        let k = key(&id);
        let resolved = self.resolve_control("switch", "panel", "kit.switch", id.as_ref());
        let explicit_radius = has_explicit_radius(&self.controls, "switch", "panel", id.as_ref())
            || has_explicit_radius(&self.controls, "switch", "panel", "kit.switch");
        let (w, h, pad): (f32, f32, f32) = (36., 19., 2.);
        let at = animate(&self.values, k, f32::from(on), t.spring(Preset::Layout)).clamp(-0.1, 1.1);
        let values = self.values.clone();
        // The system knob is a capsule about 0.6 of the track wide.
        let (knob, knob_w) = (h - 2. * pad, (w * 0.6).round());
        let track_bg = if resolved.has_override {
            let off_bg = resolved
                .fill
                .unwrap_or_else(|| pm_design::mix(c.panel, c.text, 0.18));
            let on_bg = resolved
                .selected_fill
                .or(resolved.accent)
                .unwrap_or(c.text);
            pm_design::mix(off_bg, on_bg, at.clamp(0., 1.))
        } else {
            pm_design::mix(
                pm_design::mix(c.panel, c.text, 0.18),
                c.text,
                at.clamp(0., 1.),
            )
        };
        let mut knob_div = div()
            .absolute()
            .top(px(pad))
            .left(px(pad + at * (w - knob_w - 2. * pad)))
            .w(px(knob_w))
            .h(px(knob))
            .bg(rgb(if on { c.panel } else { 0xffffff }));
        if resolved.has_override && explicit_radius {
            knob_div = knob_div.rounded(px((resolved.radius - pad).max(0.)));
        } else {
            knob_div = knob_div.rounded_full();
        }
        if resolved.shadow != Some(false) {
            knob_div = knob_div.shadow(vec![BoxShadow {
                color: ink(0x000000, 0.22).into(),
                offset: point(px(0.), px(1.)),
                blur_radius: px(2.),
                spread_radius: px(0.),
                inset: false,
            }]);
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
        if resolved.has_override {
            if resolved.hidden {
                d = d.hidden();
            }
            if explicit_radius {
                d = d.rounded(px(resolved.radius));
            }
            if let Some(bc) = resolved.border_color {
                d = d.border(px(resolved.border_width.max(1.0))).border_color(rgb(bc));
            } else if resolved.border_width > 0.0 {
                d = d.border(px(resolved.border_width));
            }
            if resolved.opacity < 1.0 {
                d = d.opacity(resolved.opacity);
            }
        }
        self.focusable(d)
    }
    /// A checkbox (16 pt, 4 pt corner) or, with `round`, a radio button. On
    /// is a fill in the check's ink with the mark in the panel colour; off
    /// is a wash and a ring of the same ink. The ink is the look's
    /// checkbox family (`checkbox.ink`), `text` in the stock look.
    pub fn check(&self, id: impl Into<SharedString>, on: bool, round: bool) -> Stateful<Div> {
        let (t, id) = (&self.t, id.into());
        let c = &t.colors;
        let check = t.look_ink(Slot::checkbox_ink(on), Host::Kit).rgb;
        let size = 16.;
        let resolved = self.resolve_control("checkbox", "panel", "kit.checkbox", id.as_ref());
        let explicit_radius = has_explicit_radius(&self.controls, "checkbox", "panel", id.as_ref())
            || has_explicit_radius(&self.controls, "checkbox", "panel", "kit.checkbox");
        let mut d = div()
            .id(id)
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(size))
            .rounded(px(if round {
                size / 2.
            } else if resolved.has_override && explicit_radius {
                resolved.radius
            } else {
                t.radius.xs
            }))
            .role(if round {
                Role::RadioButton
            } else {
                Role::CheckBox
            })
            .aria_toggled(if on { Toggled::True } else { Toggled::False });
        d = if on {
            let on_fill = if resolved.has_override {
                resolved
                    .selected_fill
                    .or(resolved.accent)
                    .or(resolved.fill)
                    .unwrap_or(check)
            } else {
                check
            };
            let mark_color = if resolved.has_override {
                resolved.active_text_color.unwrap_or(c.panel)
            } else {
                c.panel
            };
            d.bg(rgb(on_fill)).child(if round {
                div()
                    .size(px(6.))
                    .rounded_full()
                    .bg(rgb(mark_color))
                    .into_any_element()
            } else {
                self.symbol("checkmark", 10., Weight::Semibold, mark_color)
            })
        } else {
            let mut off = d;
            if resolved.has_override && let Some(fill) = resolved.fill {
                off = off.bg(rgb(fill));
            } else {
                off = off.bg(ink(check, t.translucency.hover));
            }
            if !resolved.has_override || resolved.shadow != Some(false) {
                off = off.shadow(vec![BoxShadow {
                    color: ink(check, 0.28).into(),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(0.5),
                    inset: true,
                }]);
            }
            off
        };
        if resolved.has_override {
            if resolved.hidden {
                d = d.hidden();
            }
            if let Some(bc) = resolved.border_color {
                d = d.border(px(resolved.border_width.max(1.0))).border_color(rgb(bc));
            } else if resolved.border_width > 0.0 {
                d = d.border(px(resolved.border_width));
            }
            if resolved.opacity < 1.0 {
                d = d.opacity(resolved.opacity);
            }
        }
        self.focusable(d)
    }
    /// A slider at `value` (0–1): a hairline track, the travelled part in
    /// `text` ink, a raised round knob. The view handles the drag.
    pub fn slider(&self, id: impl Into<SharedString>, value: f32) -> Stateful<Div> {
        let (t, c, id) = (&self.t, &self.t.colors, id.into());
        let resolved = self.resolve_control("slider", "panel", "kit.slider", id.as_ref());
        let explicit_radius = has_explicit_radius(&self.controls, "slider", "panel", id.as_ref())
            || has_explicit_radius(&self.controls, "slider", "panel", "kit.slider");
        let (knob, value) = (14., value.clamp(0., 1.));
        let mut track = div().w_full().h(px(4.)).rounded_full();
        track = if resolved.has_override && let Some(fill) = resolved.fill {
            track.bg(rgb(fill))
        } else {
            track.bg(ink(c.text, 0.14))
        };
        let mut filled = div().h_full().w(relative(value)).rounded_full();
        filled = if resolved.has_override
            && let Some(active) = resolved.accent.or(resolved.active_fill).or(resolved.selected_fill)
        {
            filled.bg(rgb(active))
        } else {
            filled.bg(ink(c.text, 0.62))
        };
        if resolved.has_override && explicit_radius {
            track = track.rounded(px(resolved.radius));
            filled = filled.rounded(px(resolved.radius));
        }
        let mut knob_el = div()
            .absolute()
            .left(relative(value))
            .ml(px(-knob * value))
            .size(px(knob))
            .rounded_full()
            .bg(rgb(if resolved.has_override && let Some(tc) = resolved.text_color {
                tc
            } else if t.scheme == pm_design::Scheme::Dark {
                c.text
            } else {
                c.raised
            }))
            .elevated(t, Elevation::Raised);
        if resolved.has_override && explicit_radius {
            knob_el = knob_el.rounded(px(resolved.radius));
        }
        if resolved.has_override && resolved.shadow == Some(false) {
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
        if resolved.has_override {
            if resolved.hidden {
                root = root.hidden();
            }
            if let Some(h_val) = resolved.height {
                root = root.h(px(h_val));
            }
            if resolved.opacity < 1.0 {
                root = root.opacity(resolved.opacity);
            }
        }
        root
    }
    /// A disclosure chevron for a section or tree row.
    /// Its ink is the look's disclosure family, `muted` in the stock look.
    pub fn disclosure(&self, open: bool) -> AnyElement {
        let resolved = self.resolve("disclosure", "panel", "kit.disclosure");
        let look_color = self.t.look_ink(Slot::DisclosureInk, Host::Kit).rgb;
        let color = if resolved.has_override {
            resolved
                .text_color
                .or(resolved.muted_text_color)
                .unwrap_or(look_color)
        } else {
            look_color
        };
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
        let mut resolved = self.resolve_control("listItem", "panel", "kit.row", id.as_ref());
        if let Some(row_cls) = self.controls.classes.get("row") {
            merge_resolved_style(&mut resolved, row_cls, t);
        }
        let fg = if resolved.has_override {
            if selected {
                resolved
                    .active_text_color
                    .or(resolved.text_color)
                    .unwrap_or(c.text)
            } else {
                resolved.text_color.unwrap_or(c.secondary)
            }
        } else if selected {
            c.text
        } else {
            c.secondary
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
        let mut effective = resolved.clone();
        if selected && effective.has_override && effective.selected_fill.is_some() {
            effective.fill = effective.selected_fill;
        }
        let d = apply_resolved_interactive(d, &effective);
        if selected || (effective.has_override && effective.hover_fill.is_some()) {
            d
        } else {
            let wash_radius = if effective.has_override {
                effective.radius
            } else {
                m.inner_radius
            };
            self.wash(d, k, wash_radius)
        }
    }
    /// The surface of a menu or popover drawn inside a window: `floating`
    /// with the menu elevation. (A popover with its own window is framed in
    /// glass by `popover_frame` and stays clear.)
    pub fn menu(&self) -> Div {
        let t = &self.t;
        let (resolved, explicit_radius) = self.resolve_menu();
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
        if resolved.has_override {
            let mut r = resolved;
            if !explicit_radius {
                r.radius = t.radius.lg;
            }
            apply_resolved_box(d, &r)
        } else {
            d
        }
    }
    /// A menu's one highlight, the first child of [`Kit::menu`]: `top` is the
    /// lit row's offset from the first row, `None` while nothing is lit (as
    /// the menu opens, and once the pointer has left). It appears on the row
    /// it lands on, glides between rows on the layout spring and fades out;
    /// the view keeps which row is lit in a `transient::Picker`.
    pub fn menu_light(&self, name: &str, top: Option<f32>) -> Div {
        let t = &self.t;
        let (resolved, explicit_radius) = self.resolve_menu();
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
        let outer_radius = if resolved.has_override && explicit_radius {
            resolved.radius
        } else {
            t.radius.lg
        };
        let highlight = if resolved.has_override
            && let Some(fill) = resolved.selected_fill.or(resolved.accent)
        {
            ink(fill, shown)
        } else {
            ink(t.colors.text, t.translucency.selected * shown)
        };
        div()
            .absolute()
            .left(px(t.space.xs))
            .right(px(t.space.xs))
            .top(px(t.space.xs + y))
            .h(px(t.metrics.row))
            .rounded(px(t.radius.nested(outer_radius, t.space.xs)))
            .bg(highlight)
    }
    /// A section heading in a menu: the caption role in the muted ink, at
    /// the rows' text inset.
    pub fn menu_heading(&self, label: impl Into<SharedString>) -> Div {
        let t = &self.t;
        div()
            .flex()
            .flex_none()
            .items_end()
            .h(px(t.metrics.row - t.space.xs))
            .px(px(t.space.sm))
            .pb(px(t.space.xs))
            .text_role(t, Text::Caption)
            .text_color(rgb(t.colors.muted))
            .child(label.into())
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
    /// supply rows, actions and content so commands stay owned by the view.
    pub fn utility_window(
        &self,
        title: &str,
        sidebar: Option<AnyElement>,
        actions: Vec<AnyElement>,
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
            .children(sidebar)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.utility_toolbar(title, actions))
                    .child(self.utility_content().child(content))
                    .when(!footer.is_empty(), |d| {
                        d.child(self.utility_footer().children(footer))
                    }),
            )
    }
    pub fn utility_toolbar(&self, title: &str, actions: Vec<AnyElement>) -> Div {
        let t = &self.t;
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(t.space.md))
            .min_h(px(t.metrics.toolbar))
            .px(px(t.space.xxl))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_role(t, Text::Heading)
                    .child(title.to_owned()),
            )
            .children(actions)
    }
    pub fn utility_content(&self) -> Div {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .p(px(self.t.space.xxl))
    }
    pub fn utility_sidebar(&self) -> Div {
        let t = &self.t;
        div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(t.metrics.settings_sidebar))
            .h_full()
            .p(px(t.space.md))
            .gap(px(t.space.hair))
            .bg(rgb(t.colors.panel))
            .elevated(t, Elevation::Well)
    }
    pub fn utility_footer(&self) -> Div {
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

    /// The same source-list row in Home and utility windows.
    pub fn nav_row(
        &self,
        id: impl Into<SharedString>,
        symbol: &str,
        label: String,
        count: Option<usize>,
        selected: bool,
    ) -> Stateful<Div> {
        let t = &self.t;
        let id = id.into();
        let key = key(&id);
        let mut resolved = self.resolve_control("listItem", "sidebar", "kit.navRow", id.as_ref());
        if let Some(row_cls) = self.controls.classes.get("row") {
            merge_resolved_style(&mut resolved, row_cls, t);
        }
        let explicit_radius = has_explicit_radius(&self.controls, "listItem", "sidebar", id.as_ref())
            || has_explicit_radius(&self.controls, "listItem", "sidebar", "kit.navRow");
        let radius = if resolved.has_override && explicit_radius {
            resolved.radius
        } else {
            t.space.md
        };
        let gap = t.metrics.list_gap;
        let fg = if resolved.has_override {
            if selected {
                resolved
                    .active_text_color
                    .or(resolved.text_color)
                    .unwrap_or(t.colors.text)
            } else {
                resolved.text_color.unwrap_or(t.colors.text)
            }
        } else {
            t.colors.text
        };
        let sym_color = if selected {
            if resolved.has_override {
                resolved
                    .active_text_color
                    .or(resolved.text_color)
                    .unwrap_or(t.colors.text)
            } else {
                t.colors.text
            }
        } else if resolved.has_override {
            resolved
                .muted_text_color
                .or(resolved.text_color)
                .unwrap_or(t.colors.muted)
        } else {
            t.colors.muted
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
            .rounded(px(radius))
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
            .child(self.symbol(symbol, 16., Weight::Regular, sym_color))
            .child(div().flex_1().min_w_0().truncate().child(label))
            .children(count.map(|n| {
                div()
                    .flex_none()
                    .text_role(t, Text::Caption)
                    .font_features(tabular())
                    .text_color(rgb(if resolved.has_override {
                        resolved.muted_text_color.unwrap_or(t.colors.muted)
                    } else {
                        t.colors.muted
                    }))
                    .child(n.to_string())
            }));
        let mut effective = resolved.clone();
        if effective.has_override {
            if !explicit_radius {
                effective.radius = radius;
            }
            if selected && effective.selected_fill.is_some() {
                effective.fill = effective.selected_fill;
            }
        }
        let row = apply_resolved_interactive(row, &effective);
        if selected || (effective.has_override && effective.hover_fill.is_some()) {
            row
        } else {
            self.wash(row, key, radius)
        }
    }
    pub fn vertical_separator(&self) -> Div {
        let resolved = self.resolve("divider", "panel", "kit.divider");
        let mut d = div()
            .flex_none()
            .w(px(if resolved.has_override && resolved.border_width > 0.0 {
                resolved.border_width
            } else {
                1. / self.scale
            }));
        if resolved.has_override
            && let Some(c) = resolved.border_color.or(resolved.fill)
        {
            d = d.bg(rgb(c));
        } else {
            d = d.bg(ink(self.t.colors.text, self.t.translucency.hover));
        }
        if resolved.has_override && resolved.hidden {
            d = d.hidden();
        }
        d
    }
    /// A physical-pixel hairline, shared by grouped rows.
    pub fn separator(&self) -> Div {
        let resolved = self.resolve("divider", "panel", "kit.divider");
        let mut d = div()
            .flex_none()
            .h(px(if resolved.has_override && resolved.border_width > 0.0 {
                resolved.border_width
            } else {
                1. / self.scale
            }));
        if resolved.has_override
            && let Some(c) = resolved.border_color.or(resolved.fill)
        {
            d = d.bg(rgb(c));
        } else {
            d = d.bg(ink(self.t.colors.text, self.t.translucency.hover));
        }
        if resolved.has_override && resolved.hidden {
            d = d.hidden();
        }
        d
    }
    /// A Settings-anatomy card: rows grouped on a soft fill, no outline.
    pub fn card(&self) -> Div {
        let t = &self.t;
        let resolved = self.resolve("card", "panel", "kit.card");
        let explicit_radius = has_explicit_radius(&self.controls, "card", "panel", "kit.card");
        let d = div()
            .flex()
            .flex_col()
            .corner(t, t.metrics.group_radius)
            .bg(ink(t.colors.text, t.translucency.hover));
        if resolved.has_override {
            let mut r = resolved;
            if !explicit_radius {
                r.radius = t.metrics.group_radius;
            }
            apply_resolved_box(d, &r)
        } else {
            d
        }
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
        let mut resolved = self.resolve("progress", "panel", "kit.progress");
        if let Some(badge_cls) = self.controls.classes.get("badge") {
            merge_resolved_style(&mut resolved, badge_cls, t);
        }
        let explicit_radius = has_explicit_radius(&self.controls, "progress", "panel", "kit.progress");
        // A capsule by its half height, not `rounded_full`: that clip hides
        // every child, so the bar drew no fill and no pulse.
        let height = if resolved.has_override {
            resolved.height.unwrap_or(4.)
        } else {
            4.
        };
        let mut track = div()
            .w_full()
            .h(px(height))
            .rounded(px(height / 2.))
            .overflow_hidden();
        track = if resolved.has_override && let Some(fill) = resolved.fill {
            track.bg(rgb(fill))
        } else {
            track.bg(ink(track_ink.rgb, track_ink.alpha))
        };
        if resolved.has_override && explicit_radius {
            track = track.rounded(px(resolved.radius));
        }
        let bar = match value {
            Some(value) => {
                let mut inner = div()
                    .h_full()
                    .w(relative(value.clamp(0., 1.)))
                    .rounded_full();
                inner = if resolved.has_override
                    && let Some(override_fill) = resolved.accent.or(resolved.selected_fill)
                {
                    inner.bg(rgb(override_fill))
                } else {
                    inner.bg(ink(fill.rgb, fill.alpha))
                };
                if resolved.has_override && explicit_radius {
                    inner = inner.rounded(px(resolved.radius));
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
        if resolved.has_override && resolved.opacity < 1.0 {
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
        let resolved = self.resolve("banner", "panel", "kit.banner");
        let explicit_radius = has_explicit_radius(&self.controls, "banner", "panel", "kit.banner");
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
        if resolved.has_override {
            let mut r = resolved;
            if !explicit_radius {
                r.radius = t.radius.lg;
            }
            apply_resolved_box(d, &r)
        } else {
            d
        }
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
        }
    }
}

/// Parsed numeric range and current value for a mounted `Slider` component.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliderSpecRange {
    pub min: f64,
    pub max: f64,
    pub step: Option<f64>,
    pub value: f64,
}

impl Kit {
    /// Renders a sanctioned [`UiComponentSpec`] tree into GPUI elements,
    /// enforcing protected target/command rules, resolving `spec.style` over
    /// `self.controls`, reading live values from `state` via `state_key`, and
    /// dispatching commands through `on_command`.
    pub fn render_component(
        &self,
        spec: &UiComponentSpec,
        state: &serde_json::Value,
        on_command: &Rc<dyn Fn(String, Option<serde_json::Value>)>,
    ) -> AnyElement {
        let interaction = ComponentInteraction::command_only(on_command.clone());
        self.render_component_node(spec, state, &interaction, 1)
    }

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

    fn resolve_component_style(
        &self,
        class: &str,
        surface: &str,
        spec: &UiComponentSpec,
    ) -> ResolvedControlStyle {
        let mut resolved = self.resolve(class, surface, &spec.id);
        if let Some(inline) = &spec.style {
            merge_resolved_style(&mut resolved, inline, &self.t);
        }
        resolved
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

        let (class, surface) = component_class_surface(spec.kind);
        let resolved = self.resolve_component_style(class, surface, spec);
        if resolved.hidden {
            return div().hidden().into_any_element();
        }

        let t = &self.t;
        let c = &t.colors;
        let m = &t.metrics;
        let a11y_label = spec.effective_accessibility_label();
        let state_key = effective_component_state_key(spec);
        let live_value = if spec.state_key.is_some() || spec.kind.is_interactive() {
            state_key
                .as_deref()
                .and_then(|k| lookup_state_value(state, k))
        } else {
            None
        }
        .or(spec.value.as_ref());
        let safe_cmd = safe_component_command(spec.command.as_deref());
        let cmd_args = spec.command_args.clone();
        let el_id = SharedString::from(format!("comp-{}", spec.id));
        let explicit_radius = spec
            .style
            .as_ref()
            .is_some_and(|s| s.radius.is_some() || s.shape.is_some())
            || has_explicit_radius(&self.controls, class, surface, &spec.id);

        match spec.kind {
            UiComponentKind::Row | UiComponentKind::Group => {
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
                if !explicit_radius && resolved.has_override {
                    let mut r = resolved;
                    r.radius = 0.;
                    apply_resolved_box(d, &r).into_any_element()
                } else {
                    apply_resolved_box(d, &resolved).into_any_element()
                }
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
                if !explicit_radius && resolved.has_override {
                    let mut r = resolved;
                    r.radius = 0.;
                    apply_resolved_box(d, &r).into_any_element()
                } else {
                    apply_resolved_box(d, &resolved).into_any_element()
                }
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
                let mut r = resolved;
                if !explicit_radius {
                    r.radius = t.metrics.group_radius;
                }
                apply_resolved_box(d, &r).into_any_element()
            }
            UiComponentKind::Section => {
                let open = live_value.and_then(|v| v.as_bool()).unwrap_or(true);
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
                    && let Some(cmd) = safe_cmd
                {
                    let on_cmd = interaction.on_command.clone();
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
            UiComponentKind::Divider => {
                let vertical = spec.variant.as_deref() == Some("vertical");
                let mut d = if vertical {
                    self.vertical_separator()
                } else {
                    self.separator()
                };
                if resolved.has_override
                    && let Some(col) = resolved.border_color.or(resolved.fill)
                {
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
                let mut effective = resolved;
                if active {
                    if effective.selected_fill.is_some() {
                        effective.fill = effective.selected_fill;
                    }
                    if let Some(at) = effective.active_text_color {
                        effective.text_color = Some(at);
                    }
                }
                let mut btn = self.button_with_resolved(
                    el_id,
                    label,
                    kind,
                    spec.icon.as_deref(),
                    None,
                    &effective,
                );
                if active
                    && effective.selected_fill.is_none()
                    && (!effective.has_override || effective.fill.is_none())
                {
                    btn = btn.bg(rgb(c.selected_fill));
                }
                if is_toggle {
                    btn = btn
                        .aria_toggled(if active { Toggled::True } else { Toggled::False });
                } else {
                    btn = btn.aria_label(a11y_label);
                }
                if let Some(tip) = &spec.tooltip {
                    btn = btn.tooltip(self.tooltip(tip.clone()));
                }
                btn = btn.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                if effective.disabled {
                    self.disabled(btn).into_any_element()
                } else {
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
                let mut effective = resolved;
                if active && effective.selected_fill.is_some() {
                    effective.fill = effective.selected_fill;
                }
                let mut btn = self.icon_button_with_resolved(
                    el_id,
                    sym,
                    a11y_label,
                    spec.tooltip.clone().map(SharedString::from),
                    active,
                    None,
                    &effective,
                );
                btn = btn.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                if effective.disabled {
                    self.disabled(btn).into_any_element()
                } else {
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
                    .switch(el_id, on)
                    .aria_label(a11y_label)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                if let Some(tip) = &spec.tooltip {
                    sw = sw.tooltip(self.tooltip(tip.clone()));
                }
                if !resolved.disabled {
                    sw = attach_boolean_toggle_click(
                        sw,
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
                    .check(el_id, on, round)
                    .aria_label(a11y_label.clone())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
                if let Some(tip) = &spec.tooltip {
                    chk = chk.tooltip(self.tooltip(tip.clone()));
                }
                if !resolved.disabled {
                    chk = attach_boolean_toggle_click(
                        chk,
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
                    .slider(el_id, norm)
                    .aria_label(a11y_label)
                    .min_w(px(72.))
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
                    sl = sl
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
                    .rounded(px(m.control_radius))
                    .bg(rgb(c.field))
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
                let seg_radius = if resolved.has_override {
                    t.radius.nested(resolved.radius, 2.)
                } else {
                    t.radius.nested(m.control_radius, 2.)
                };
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
                        resolved
                            .active_text_color
                            .or(resolved.text_color)
                            .unwrap_or(c.text)
                    } else {
                        resolved.text_color.unwrap_or(c.secondary)
                    };
                    let mut seg = div()
                        .id(SharedString::from(format!("comp-{}-{}", spec.id, opt.id)))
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
                        seg = seg.on_click(move |_, _, _| {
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
                let display_label = selected_opt
                    .map(|o| o.label.clone())
                    .or_else(|| spec.label.clone())
                    .unwrap_or_else(|| a11y_label.clone());
                let trail = if is_select {
                    "chevron.up.chevron.down"
                } else {
                    "chevron.down"
                };
                let mut btn = self
                    .button_with_resolved(
                        el_id,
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
                if resolved.has_override {
                    let mut r = resolved;
                    if !explicit_radius {
                        r.radius = 0.;
                    }
                    d = apply_resolved_box(d, &r);
                }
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
                if resolved.has_override {
                    let mut r = resolved;
                    if !explicit_radius {
                        r.radius = m.control_radius;
                    }
                    d = apply_resolved_box(d, &r);
                }
                let mut d = d.id(el_id).aria_label(a11y_label);
                if let Some(tip) = &spec.tooltip {
                    d = d.tooltip(self.tooltip(tip.clone()));
                }
                d.into_any_element()
            }
        }
    }
}

fn component_class_surface(kind: UiComponentKind) -> (&'static str, &'static str) {
    match kind {
        UiComponentKind::Row
        | UiComponentKind::Column
        | UiComponentKind::Stack
        | UiComponentKind::Group
        | UiComponentKind::Divider
        | UiComponentKind::Spacer => ("", "panel"),
        UiComponentKind::Card => ("card", "panel"),
        UiComponentKind::Section => ("disclosure", "panel"),
        UiComponentKind::Button | UiComponentKind::Toggle => ("button", "panel"),
        UiComponentKind::IconButton => ("iconButton", "panel"),
        UiComponentKind::Segmented => ("segmented", "panel"),
        UiComponentKind::Switch => ("switch", "panel"),
        UiComponentKind::Checkbox => ("checkbox", "panel"),
        UiComponentKind::Slider => ("slider", "panel"),
        UiComponentKind::Input => ("input", "panel"),
        UiComponentKind::Select => ("select", "panel"),
        UiComponentKind::MenuButton => ("menuButton", "panel"),
        UiComponentKind::TabBar => ("tabBar", "panelHeader"),
        UiComponentKind::Label => ("label", "panel"),
        UiComponentKind::Badge => ("badge", "panel"),
        UiComponentKind::Icon => ("icon", "panel"),
        UiComponentKind::Progress => ("progress", "panel"),
    }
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
    let on_change = interaction.on_value_change.clone();
    el.on_click(move |_, _, _| {
        if let (Some(k), Some(cb)) = (&state_key, &on_change) {
            cb(k.clone(), serde_json::json!(next));
        }
        if let Some(c) = &safe_cmd {
            let payload = merge_command_args_with_checked(cmd_args.as_ref(), next);
            on_cmd(c.clone(), Some(payload));
        }
    })
}

struct Tip {
    text: SharedString,
    tokens: Tokens,
    controls: ControlStyleRegistry,
}
impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = &self.tokens;
        let resolved = if self.controls.is_empty() {
            ResolvedControlStyle::unmodified(t)
        } else {
            self.controls.resolve(t, "popover", "popover", "kit.tooltip")
        };
        let explicit_radius = has_explicit_radius(&self.controls, "popover", "popover", "kit.tooltip");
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
        let bubble = if resolved.has_override {
            let mut r = resolved;
            if !explicit_radius {
                r.radius = t.radius.sm;
            }
            apply_resolved_box(bubble, &r)
        } else {
            bubble
        };
        // GPUI anchors a tooltip at the pointer: sit just below it.
        div().pt(px(t.space.md)).pl(px(t.space.xs)).child(bubble)
    }
}
/// A tooltip builder naming a control's action.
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
