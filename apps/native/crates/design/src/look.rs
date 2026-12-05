//! Looks: the control recipes a theme carries beside its tokens
//! (`themes.register({ controls, scopes })`), resolved here for every host
//! that draws the control. There is no other registry or file: the recipes
//! live in the theme, the theme lives in its extension's source.
//!
//! Slice 1 (`ui-customization.md` §11) holds one shared field, the
//! checkbox's ink: the checked box and the unchecked box's outline. The GPUI
//! kit (`Kit::check`) and V4's drawn check read it through [`Checkbox::ink`],
//! each keeping its own stock paint when no recipe sets it, so the stock look
//! stays pixel-identical on both.
//!
//! **Precedence.** A look is layers: the window-wide recipe, then its
//! `panel:<id>` scope. Each layer is resolved for the active state first
//! (`on.ink`, else `ink`), and only then do the layers fold, later wins. So a
//! scope's plain `ink` beats the root's `on.ink` while checked: a recursive
//! merge followed by one state fold would show the root's `on.ink` instead
//! (Sol's counterexample, `tests` below).
//!
//! **Floors.** A recipe paint under 3:1 against the panel (the non-text
//! floor) is not drawn: the host's stock paint stays and the read reports why.
//!
//! **Native knobs** (slice 3): where the stock UI hosts a real AppKit
//! control, a recipe sets only that class's public knobs, under `native`.
//! The first is the slider's track fill (`controls.slider.native.fill` →
//! `NSSlider.trackFillColor`); with no recipe the host sets nothing and the
//! system draws its own fill.
//!
//! **Scope ids** (slice 2, [`ScopeId`]): a surface (`timeline`, `inspector`,
//! …) or `panel:<id>`. A panel draws with the root, then its surface's scope,
//! then its own. The panel id is the one the panel docks under: a fork of a
//! built-in keeps the built-in's id (`panel:timeline`), an extension's panel
//! its own, and content an extension slots into a panel takes that panel's
//! scope, never one of its own.
use crate::{Tokens, color};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

pub mod materials;
pub mod select;

/// A scope key's prefix: `panel:<id>`, a built-in or extension panel id.
pub const PANEL_SCOPE: &str = "panel:";
/// Scopes one theme may name.
const MAX_SCOPES: usize = 16;
/// Every surface scope id, stable across releases: `pm_design::Surface` in
/// camelCase, with `InspectorRow` as `inspector`.
pub const SURFACE_SCOPES: [&str; 16] = [
    "toolbar", "statusBar", "sidebar", "menu", "palette", "sheet", "popover", "viewer",
    "viewerOverlay", "timeline", "inspector", "list", "panel", "agentPanel", "composer",
    "floatingBar",
];
/// The surface scopes a recipe reaches today: the ones a docked panel draws
/// on ([`surface_of`]). The rest are refused until a renderer reads them.
pub const REACHABLE_SURFACES: [&str; 5] = ["timeline", "viewer", "inspector", "agentPanel", "panel"];
/// The surface a docked panel draws on.
pub fn surface_of(panel: &str) -> &'static str {
    match panel {
        "timeline" => "timeline",
        "viewer" => "viewer",
        "inspector" => "inspector",
        "agent" => "agentPanel",
        _ => "panel",
    }
}

/// A scope: a surface or one panel.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScopeId {
    Surface(&'static str),
    Panel(String),
}
impl ScopeId {
    /// `"timeline"` or `"panel:<id>"`, refused with the valid forms.
    pub fn parse(key: &str) -> Result<Self, String> {
        if let Some(id) = key.strip_prefix(PANEL_SCOPE) {
            return (1..=128)
                .contains(&id.len())
                .then(|| ScopeId::Panel(id.to_owned()))
                .ok_or_else(|| format!("scopes.{key}: a panel scope is \"panel:<id>\", a panel id from pm.ui.surfaces()."));
        }
        SURFACE_SCOPES
            .iter()
            .find(|s| **s == key)
            .map(|s| ScopeId::Surface(s))
            .ok_or_else(|| {
                format!(
                    "scopes.{key}: a scope is a surface ({}) or \"panel:<id>\", a panel id from pm.ui.surfaces().",
                    REACHABLE_SURFACES.join(", ")
                )
            })
    }
    /// The scopes panel `id` draws with, outermost first.
    pub fn chain(panel: &str) -> [ScopeId; 2] {
        [ScopeId::Surface(surface_of(panel)), ScopeId::Panel(panel.to_owned())]
    }
    /// The key as a theme writes it.
    pub fn key(&self) -> String {
        match self {
            ScopeId::Surface(s) => (*s).to_owned(),
            ScopeId::Panel(id) => format!("{PANEL_SCOPE}{id}"),
        }
    }
    /// A panel that draws in this scope (a surface's own panel, or any
    /// panel for `panel`), for reading a scope's effective values.
    fn sample_panel(&self) -> &str {
        match self {
            ScopeId::Panel(id) => id,
            ScopeId::Surface("agentPanel") => "agent",
            ScopeId::Surface("panel") => "",
            ScopeId::Surface(s) => s,
        }
    }
}
/// The non-text contrast floor a control paint keeps against its ground.
pub const NON_TEXT_FLOOR: f32 = 3.;

/// A colour a recipe names: a literal or a colour token, resolved against
/// the window's tokens when they are built.
#[derive(Clone, Debug, PartialEq)]
pub enum Paint {
    Rgb(u32),
    Token(String),
}
impl Paint {
    fn parse(value: &Value, at: &str) -> Result<Self, String> {
        let text = value.as_str().ok_or_else(|| {
            format!("{at} needs a \"#rrggbb\" colour or a colour token such as \"colors.accent\".")
        })?;
        if let Some(hex) = text.strip_prefix('#') {
            return hex
                .len()
                .eq(&6)
                .then(|| u32::from_str_radix(hex, 16).ok())
                .flatten()
                .map(Paint::Rgb)
                .ok_or_else(|| format!("{at}: \"{text}\" is not a \"#rrggbb\" colour."));
        }
        if text.starts_with("colors.") && Tokens::PATCHABLE.contains(&text) {
            return Ok(Paint::Token(text.to_owned()));
        }
        Err(format!(
            "{at}: \"{text}\" is not a colour token. Use \"#rrggbb\" or one of: {}.",
            Tokens::PATCHABLE
                .iter()
                .filter(|n| n.starts_with("colors."))
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }
    fn resolve(&self, t: &Tokens) -> u32 {
        match self {
            Paint::Rgb(c) => *c,
            // `parse` admitted only patchable colour tokens.
            Paint::Token(name) => t.field(name).unwrap_or_default() as u32,
        }
    }
    fn json(&self) -> Value {
        match self {
            Paint::Rgb(c) => Value::from(hex(*c)),
            Paint::Token(name) => Value::from(name.as_str()),
        }
    }
}

/// One layer's checkbox recipe: `ink`, and `on.ink` for the checked state.
#[derive(Clone, Debug, Default, PartialEq)]
struct CheckboxLayer {
    ink: Option<Paint>,
    on: Option<Paint>,
}
impl CheckboxLayer {
    /// This layer's paint in a state: the state's own field, else the base.
    fn state(&self, on: bool) -> Option<&Paint> {
        if on { self.on.as_ref().or(self.ink.as_ref()) } else { self.ink.as_ref() }
    }
}

/// One layer's slider recipe: the AppKit slider's public knobs (`native`).
#[derive(Clone, Debug, Default, PartialEq)]
struct SliderLayer {
    /// `native.fill`: the track's filled part (`trackFillColor`).
    fill: Option<Paint>,
}

/// One layer of a look: the controls it restyles and its materials.
#[derive(Clone, Debug, Default, PartialEq)]
struct Layer {
    checkbox: CheckboxLayer,
    slider: SliderLayer,
    materials: materials::Layer,
}
impl Layer {
    /// A layer's `controls` and `materials` (a theme's root, or one scope).
    fn parse_fields(&mut self, controls: Option<&Value>, mats: Option<&Value>, at: &str) -> Result<(), String> {
        if let Some(controls) = controls.filter(|c| !c.is_null()) {
            let parsed = Layer::parse(controls, &format!("{at}controls"))?;
            (self.checkbox, self.slider) = (parsed.checkbox, parsed.slider);
        }
        if let Some(mats) = mats.filter(|m| !m.is_null()) {
            self.materials = materials::Layer::parse(mats, &format!("{at}materials"))?;
        }
        Ok(())
    }
    fn parse(controls: &Value, at: &str) -> Result<Self, String> {
        let controls = controls
            .as_object()
            .ok_or_else(|| format!("{at} needs an object of control recipes."))?;
        let mut layer = Layer::default();
        for (kind, recipe) in controls {
            let at = format!("{at}.{kind}");
            match kind.as_str() {
                "checkbox" => layer.checkbox = checkbox(recipe, &at)?,
                "slider" => layer.slider = slider(recipe, &at)?,
                _ => return Err(format!("{at}: unknown control. Recipes reach: checkbox, slider.")),
            }
        }
        Ok(layer)
    }
}
fn checkbox(recipe: &Value, at: &str) -> Result<CheckboxLayer, String> {
    let fields = recipe
        .as_object()
        .ok_or_else(|| format!("{at} needs an object such as {{ ink: \"#ff3b30\" }}."))?;
    let mut out = CheckboxLayer::default();
    for (field, value) in fields {
        match field.as_str() {
            "ink" => out.ink = Some(Paint::parse(value, &format!("{at}.ink"))?),
            "on" => {
                let state = value
                    .as_object()
                    .ok_or_else(|| format!("{at}.on needs an object such as {{ ink: \"#ff3b30\" }}."))?;
                for (field, value) in state {
                    match field.as_str() {
                        "ink" => out.on = Some(Paint::parse(value, &format!("{at}.on.ink"))?),
                        _ => return Err(format!("{at}.on.{field}: unknown field. A checkbox state sets: ink.")),
                    }
                }
            }
            _ => return Err(format!("{at}.{field}: unknown field. A checkbox recipe sets: ink, on.")),
        }
    }
    Ok(out)
}

/// A slider is the system's `NSSlider`: a recipe sets its public knobs under
/// `native`, and nothing else (the knob and the track's shape are the
/// system's).
fn slider(recipe: &Value, at: &str) -> Result<SliderLayer, String> {
    let fields = recipe
        .as_object()
        .ok_or_else(|| format!("{at} needs an object such as {{ native: {{ fill: \"#ff3b30\" }} }}."))?;
    let mut out = SliderLayer::default();
    for (field, value) in fields {
        match field.as_str() {
            "native" => {
                let knobs = value
                    .as_object()
                    .ok_or_else(|| format!("{at}.native needs an object such as {{ fill: \"#ff3b30\" }}."))?;
                for (knob, value) in knobs {
                    match knob.as_str() {
                        "fill" => out.fill = Some(Paint::parse(value, &format!("{at}.native.fill"))?),
                        _ => {
                            return Err(format!(
                                "{at}.native.{knob}: unknown knob. An NSSlider's look sets: fill (its track fill)."
                            ));
                        }
                    }
                }
            }
            _ => {
                return Err(format!(
                    "{at}.{field}: unknown field. A slider is the system's NSSlider: set its knobs under native (native.fill)."
                ));
            }
        }
    }
    Ok(out)
}

/// A theme's recipes, validated: the window-wide layer and its `panel:<id>`
/// scopes. `Default` is the stock look (no recipe anywhere).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recipes {
    root: Layer,
    scopes: BTreeMap<ScopeId, Layer>,
}
impl Recipes {
    /// The `controls` and `scopes` of a `themes.register` input. Anything
    /// unknown is refused with the names that are valid, so a broken recipe
    /// never registers (publish refuses it before anything goes live).
    pub fn parse(theme: &Value) -> Result<Self, String> {
        let mut out = Recipes::default();
        out.root.parse_fields(theme.get("controls"), theme.get("materials"), "")?;
        let Some(scopes) = theme.get("scopes").filter(|s| !s.is_null()) else {
            return Ok(out);
        };
        let scopes = scopes
            .as_object()
            .ok_or("scopes needs an object keyed by a surface or \"panel:<id>\".")?;
        if scopes.len() > MAX_SCOPES {
            return Err(format!("scopes: at most {MAX_SCOPES} scopes per theme."));
        }
        for (key, scope) in scopes {
            let id = ScopeId::parse(key)?;
            if let ScopeId::Surface(s) = id
                && !REACHABLE_SURFACES.contains(&s)
            {
                return Err(format!(
                    "scopes.{key}: no recipe reaches the {s} surface yet. Surface scopes: {}.",
                    REACHABLE_SURFACES.join(", ")
                ));
            }
            let fields = scope
                .as_object()
                .ok_or_else(|| format!("scopes.{key} needs an object such as {{ controls: {{ … }} }}."))?;
            if let Some(field) = fields.keys().find(|f| !matches!(f.as_str(), "controls" | "materials")) {
                return Err(format!("scopes.{key}.{field}: unknown field. A scope sets: controls, materials."));
            }
            let mut layer = Layer::default();
            layer.parse_fields(fields.get("controls"), fields.get("materials"), &format!("scopes.{key}."))?;
            out.scopes.insert(id, layer);
        }
        Ok(out)
    }
    pub fn is_empty(&self) -> bool {
        *self == Recipes::default()
    }
    /// The scopes this look names.
    pub fn scopes(&self) -> impl Iterator<Item = &ScopeId> {
        self.scopes.keys()
    }
    /// The panel to read a scope's effective values in.
    pub fn sample_panel(scope: &ScopeId) -> &str {
        scope.sample_panel()
    }
    /// The layers that apply in `panel` (window-wide when `None`), earliest
    /// first: the root, the panel's surface, the panel.
    fn layers(&self, panel: Option<&str>) -> impl Iterator<Item = &Layer> {
        std::iter::once(&self.root).chain(
            panel
                .map(ScopeId::chain)
                .into_iter()
                .flatten()
                .filter_map(|s| self.scopes.get(&s)),
        )
    }
    /// The materials layers that apply in `panel`, earliest first.
    fn materials(&self, panel: Option<&str>) -> Vec<&materials::Layer> {
        self.layers(panel).map(|l| &l.materials).collect()
    }
    /// The winning paint for a state: each layer resolved for the state, then
    /// the later layer wins.
    fn checkbox_paint(&self, panel: Option<&str>, on: bool) -> Option<&Paint> {
        self.layers(panel).filter_map(|l| l.checkbox.state(on)).last()
    }
    /// The winning track fill: the later layer that sets one.
    fn slider_paint(&self, panel: Option<&str>) -> Option<&Paint> {
        self.layers(panel).filter_map(|l| l.slider.fill.as_ref()).last()
    }
    /// What the hosts draw in `panel`, token paints resolved against `t`
    /// and paints under the floor left to the host's stock.
    pub fn resolve(&self, panel: Option<&str>, t: &Tokens) -> Styles {
        let ink = |on| {
            self.checkbox_paint(panel, on)
                .map(|p| p.resolve(t))
                .filter(|&c| color::contrast(c, t.colors.panel) >= NON_TEXT_FLOOR)
        };
        let fill = self
            .slider_paint(panel)
            .map(|p| p.resolve(t))
            .filter(|&c| color::contrast(c, t.colors.panel) >= NON_TEXT_FLOOR);
        Styles {
            checkbox: Checkbox {
                ink: [ink(false), ink(true)],
            },
            slider: Slider { fill },
            materials: materials::resolve(&self.materials(panel), t),
        }
    }
    /// Why a recipe paint in `panel` is not drawn (the contrast floor).
    pub fn diagnostics(&self, panel: Option<&str>, t: &Tokens) -> Vec<String> {
        let mut out = Vec::new();
        for (on, state) in [(false, "ink"), (true, "on.ink")] {
            if let Some(paint) = self.checkbox_paint(panel, on) {
                let c = paint.resolve(t);
                let ratio = color::contrast(c, t.colors.panel);
                if ratio < NON_TEXT_FLOOR {
                    out.push(format!(
                        "checkbox.{state} {} is {ratio:.2}:1 against the panel ({}); a control keeps {NON_TEXT_FLOOR}:1, so the stock ink draws.",
                        hex(c),
                        hex(t.colors.panel)
                    ));
                }
            }
        }
        if let Some(paint) = self.slider_paint(panel) {
            let c = paint.resolve(t);
            let ratio = color::contrast(c, t.colors.panel);
            if ratio < NON_TEXT_FLOOR {
                out.push(format!(
                    "slider.native.fill {} is {ratio:.2}:1 against the panel ({}); a control keeps {NON_TEXT_FLOOR}:1, so the system fill draws.",
                    hex(c),
                    hex(t.colors.panel)
                ));
            }
        }
        out.extend(materials::diagnostics(&self.materials(panel), t));
        out
    }
    /// The recipe as the theme gave it, for the read topic: the root, or
    /// one scope's own layer.
    pub fn recipe_json(&self, scope: Option<&ScopeId>) -> Value {
        let Some(layer) = (match scope {
            None => Some(&self.root),
            Some(s) => self.scopes.get(s),
        }) else {
            return Value::Null;
        };
        let c = &layer.checkbox;
        let mut checkbox = serde_json::Map::new();
        if let Some(ink) = &c.ink {
            checkbox.insert("ink".into(), ink.json());
        }
        if let Some(on) = &c.on {
            checkbox.insert("on".into(), serde_json::json!({ "ink": on.json() }));
        }
        let mut out = serde_json::json!({ "checkbox": checkbox });
        if let Some(fill) = &layer.slider.fill {
            out["slider"] = serde_json::json!({ "native": { "fill": fill.json() } });
        }
        let materials = layer.materials.json();
        if materials.as_object().is_some_and(|m| !m.is_empty()) {
            out["materials"] = materials;
        }
        out
    }
}

/// The checkbox as a host draws it: the ink unchecked and checked, `None`
/// where no recipe applies (the host keeps its stock paint).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Checkbox {
    ink: [Option<u32>; 2],
}
impl Checkbox {
    /// The ink in a state, or the host's `stock` ink.
    pub fn ink(&self, on: bool, stock: u32) -> u32 {
        self.ink[usize::from(on)].unwrap_or(stock)
    }
    /// Whether a recipe paints the state.
    pub fn styled(&self, on: bool) -> bool {
        self.ink[usize::from(on)].is_some()
    }
}

/// The AppKit slider's knobs as a recipe resolves them: `None` where no
/// recipe applies, and the host leaves the knob unset (the system's own).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Slider {
    /// `trackFillColor`.
    pub fill: Option<u32>,
}

/// Every resolved recipe field for one scope.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Styles {
    pub checkbox: Checkbox,
    pub slider: Slider,
    pub materials: materials::Materials,
}

/// The look a set of tokens draws with: the theme's recipes and what they
/// resolve to in the scope these tokens are for. It rides on [`Tokens`], so
/// every host that already takes tokens takes the look, and a recipe-only
/// change still makes the tokens differ (the `retheme` path).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    recipes: Arc<Recipes>,
    /// Token values one panel draws with over the window's, set as given
    /// (nothing derives from them): the legacy importer's v1 timeline
    /// surface (`panel:timeline`), in this scheme.
    scoped: Arc<BTreeMap<String, Vec<(String, f64)>>>,
    panel: Option<Arc<str>>,
    pub styles: Styles,
}
/// Per panel id, token values over the window's ([`Tokens::with_scoped`]).
pub type Scoped = BTreeMap<String, Vec<(String, f64)>>;
impl Look {
    pub fn recipes(&self) -> &Recipes {
        &self.recipes
    }
    /// The panel these tokens are scoped to.
    pub fn panel(&self) -> Option<&str> {
        self.panel.as_deref()
    }
}

impl Tokens {
    /// These tokens with `recipes` as their look, window-wide. Call after
    /// every patch: token paints resolve against these values.
    pub fn with_recipes(mut self, recipes: Arc<Recipes>) -> Self {
        let styles = recipes.resolve(None, &self);
        self.look = Look { recipes, scoped: self.look.scoped.clone(), panel: None, styles };
        self
    }
    /// These tokens with per-panel token values ([`Look`]'s `scoped`),
    /// each checked as a patch value. A value pm-design refuses is refused
    /// here, and the tokens stay as they were.
    pub fn with_scoped(mut self, scoped: Arc<Scoped>) -> Result<Self, crate::PatchError> {
        for values in scoped.values() {
            let mut probe = self.clone();
            for (name, value) in values {
                probe.set_field(name, *value)?;
            }
        }
        self.look.scoped = scoped;
        Ok(self)
    }
    /// These tokens as panel `id` draws with them: its scoped token values,
    /// then its surface's and its own recipe scopes over the window-wide
    /// recipe, token paints resolved in the panel. Cheap when nothing names
    /// the panel.
    pub fn panel(&self, id: &str) -> Tokens {
        let mut t = self.clone();
        if let Some(values) = self.look.scoped.get(id) {
            for (name, value) in values {
                // `with_scoped` checked every value.
                let _ = t.set_field(name, *value);
            }
        }
        if !self.look.recipes.is_empty() {
            t.look.styles = self.look.recipes.resolve(Some(id), &t);
            t.look.panel = Some(id.into());
        }
        t
    }
}

fn hex(c: u32) -> String {
    format!("#{c:06x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Accessibility, Scheme};
    use serde_json::json;

    const RED: u32 = 0xff3b30;
    const BLUE: u32 = 0x0a84ff;
    const GREEN: u32 = 0x30d158;

    fn dark() -> Tokens {
        Tokens::new(Scheme::Dark, Accessibility::default())
    }
    fn styles(theme: Value, panel: Option<&str>) -> Checkbox {
        Recipes::parse(&theme).unwrap().resolve(panel, &dark()).checkbox
    }

    /// The precedence table: (theme, panel asked for, unchecked, checked).
    /// `None` is the host's stock ink.
    #[test]
    fn precedence_table() {
        let table: Vec<(&str, Value, Option<&str>, Option<u32>, Option<u32>)> = vec![
            ("stock: no recipe", json!({}), None, None, None),
            ("root ink, both states", json!({"controls":{"checkbox":{"ink":"#ff3b30"}}}), None, Some(RED), Some(RED)),
            ("root on.ink, checked only", json!({"controls":{"checkbox":{"on":{"ink":"#ff3b30"}}}}), None, None, Some(RED)),
            ("root state beats root base", json!({"controls":{"checkbox":{"ink":"#0a84ff","on":{"ink":"#ff3b30"}}}}), None, Some(BLUE), Some(RED)),
            ("root reaches a panel with no scope",
                json!({"controls":{"checkbox":{"ink":"#ff3b30"}}}), Some("inspector"), Some(RED), Some(RED)),
            ("scope beats root in its panel",
                json!({"controls":{"checkbox":{"ink":"#ff3b30"}},"scopes":{"panel:inspector":{"controls":{"checkbox":{"ink":"#0a84ff"}}}}}),
                Some("inspector"), Some(BLUE), Some(BLUE)),
            ("scope stays out of another panel",
                json!({"controls":{"checkbox":{"ink":"#ff3b30"}},"scopes":{"panel:inspector":{"controls":{"checkbox":{"ink":"#0a84ff"}}}}}),
                Some("mixer"), Some(RED), Some(RED)),
            ("scope alone leaves the window stock",
                json!({"scopes":{"panel:inspector":{"controls":{"checkbox":{"ink":"#0a84ff"}}}}}), None, None, None),
            // Sol's counterexample: a later layer's plain field against an
            // earlier layer's state. Resolving each layer per state first, the
            // scope's `ink` wins while checked too; merging recursively and
            // folding states once would draw the root's red.
            ("later plain ink beats earlier on.ink",
                json!({"controls":{"checkbox":{"on":{"ink":"#ff3b30"}}},"scopes":{"panel:inspector":{"controls":{"checkbox":{"ink":"#0a84ff"}}}}}),
                Some("inspector"), Some(BLUE), Some(BLUE)),
            ("later on.ink beats earlier ink only while checked",
                json!({"controls":{"checkbox":{"ink":"#ff3b30"}},"scopes":{"panel:inspector":{"controls":{"checkbox":{"on":{"ink":"#30d158"}}}}}}),
                Some("inspector"), Some(RED), Some(GREEN)),
            ("a token paint resolves against the window's tokens",
                json!({"controls":{"checkbox":{"ink":"colors.accent"}}}), None, Some(dark().colors.accent), Some(dark().colors.accent)),
        ];
        for (name, theme, panel, off, on) in table {
            let c = styles(theme, panel);
            let got = (c.styled(false).then(|| c.ink(false, 0)), c.styled(true).then(|| c.ink(true, 0)));
            assert_eq!(got, (off, on), "{name}");
        }
    }

    #[test]
    fn stock_keeps_each_hosts_own_paint() {
        let t = dark();
        assert_eq!(t.look, Look::default());
        let c = t.panel("inspector").look.styles.checkbox;
        assert_eq!((c.ink(false, 7), c.ink(true, 9)), (7, 9));
        // An empty recipe is the stock look, equal tokens included.
        let empty = dark().with_recipes(Arc::new(Recipes::parse(&json!({"controls":{}})).unwrap()));
        assert_eq!(empty, t);
    }

    #[test]
    fn a_recipe_only_change_makes_the_tokens_differ() {
        let a = dark().with_recipes(Arc::new(Recipes::parse(&json!({"controls":{"checkbox":{"ink":"#ff3b30"}}})).unwrap()));
        let b = dark().with_recipes(Arc::new(Recipes::parse(&json!({"controls":{"checkbox":{"ink":"#0a84ff"}}})).unwrap()));
        assert_eq!(a.colors, b.colors);
        assert_ne!(a, b, "the retheme path compares tokens");
        // A scope edit reaches its panel and leaves another panel's look as it was.
        let c = dark().with_recipes(Arc::new(Recipes::parse(&json!({"controls":{"checkbox":{"ink":"#ff3b30"}},
            "scopes":{"panel:inspector":{"controls":{"checkbox":{"ink":"#0a84ff"}}}}})).unwrap()));
        assert_eq!(c.panel("mixer").look.styles, a.panel("mixer").look.styles);
        assert_ne!(c.panel("inspector").look.styles, a.panel("inspector").look.styles);
    }

    #[test]
    fn a_paint_under_the_floor_keeps_the_stock_ink() {
        let t = dark();
        let near = color::mix(t.colors.panel, 0xffffff, 0.04);
        let theme = json!({"controls":{"checkbox":{"ink":format!("#{near:06x}")}}});
        let r = Recipes::parse(&theme).unwrap();
        assert!(!r.resolve(None, &t).checkbox.styled(false));
        let d = r.diagnostics(None, &t);
        assert_eq!(d.len(), 2, "{d:?}");
        assert!(d[0].contains("3:1"), "{d:?}");
        assert!(r.diagnostics(None, &Tokens::new(Scheme::Light, Accessibility::default())).is_empty());
    }

    #[test]
    fn invalid_recipes_are_refused_with_the_valid_names() {
        for (theme, says) in [
            (json!({"controls":{"switch":{"ink":"#ff0000"}}}), "Recipes reach: checkbox, slider"),
            (json!({"controls":{"slider":{"fill":"#ff0000"}}}), "set its knobs under native"),
            (json!({"controls":{"slider":{"native":{"knob":"#ff0000"}}}}), "sets: fill"),
            (json!({"controls":{"slider":{"native":{"fill":"red"}}}}), "colors.accent"),
            (json!({"controls":{"slider":{"native":"#ff0000"}}}), "native needs an object"),
            (json!({"controls":{"checkbox":{"fill":"#ff0000"}}}), "sets: ink, on"),
            (json!({"controls":{"checkbox":{"ink":"red"}}}), "colors.accent"),
            (json!({"controls":{"checkbox":{"ink":"#ff00"}}}), "not a \"#rrggbb\""),
            (json!({"controls":{"checkbox":{"ink":"colors.nonsense"}}}), "not a colour token"),
            (json!({"controls":{"checkbox":{"on":{"fill":"#ff0000"}}}}), "state sets: ink"),
            (json!({"scopes":{"timelines":{"controls":{}}}}), "\"panel:<id>\""),
            (json!({"scopes":{"panel:":{"controls":{}}}}), "panel scope is"),
            (json!({"scopes":{"toolbar":{"controls":{}}}}), "no recipe reaches the toolbar surface"),
            (json!({"scopes":{"panel:inspector":{"tokens":{}}}}), "scope sets: controls, materials"),
            (json!({"controls":[]}), "object of control recipes"),
        ] {
            let error = Recipes::parse(&theme).unwrap_err();
            assert!(error.contains(&says), "{theme}: {error}");
        }
        let many: serde_json::Map<String, Value> =
            (0..17).map(|i| (format!("panel:p{i}"), json!({"controls":{}}))).collect();
        assert!(Recipes::parse(&json!({"scopes": many})).is_err());
        assert!(Recipes::parse(&json!({"tokens":{"colors.accent":"#ff0000"}})).unwrap().is_empty());
    }

    #[test]
    fn the_read_names_the_recipe_as_written() {
        let r = Recipes::parse(&json!({"controls":{"checkbox":{"ink":"colors.accent","on":{"ink":"#FF3B30"}}},
            "scopes":{"panel:inspector":{"controls":{"checkbox":{"ink":"#0a84ff"}}}}})).unwrap();
        let panel = |id: &str| ScopeId::Panel(id.into());
        assert_eq!(r.recipe_json(None), json!({"checkbox":{"ink":"colors.accent","on":{"ink":"#ff3b30"}}}));
        assert_eq!(r.recipe_json(Some(&panel("inspector"))), json!({"checkbox":{"ink":"#0a84ff"}}));
        assert_eq!(r.recipe_json(Some(&panel("mixer"))), Value::Null);
        assert_eq!(r.scopes().map(ScopeId::key).collect::<Vec<_>>(), ["panel:inspector"]);
    }

    /// Slice 3: the slider's native track fill. Unset is the system's
    /// own fill (the host sets nothing); the later layer wins; a token
    /// resolves in the panel; a paint under the floor stays the system's.
    #[test]
    fn the_slider_track_fill_resolves_per_scope() {
        let fill = |theme: Value, panel: Option<&str>| Recipes::parse(&theme).unwrap().resolve(panel, &dark()).slider.fill;
        let root = json!({"controls":{"slider":{"native":{"fill":"#ff3b30"}}}});
        let scoped = json!({"controls":{"slider":{"native":{"fill":"#ff3b30"}}},
            "scopes":{"panel:com.example.meter":{"controls":{"slider":{"native":{"fill":"#0a84ff"}}}}}});
        let table: Vec<(&str, Value, Option<&str>, Option<u32>)> = vec![
            ("stock: the system's fill", json!({}), Some("mixer"), None),
            ("a checkbox recipe leaves the slider alone", json!({"controls":{"checkbox":{"ink":"#ff3b30"}}}), Some("mixer"), None),
            ("root reaches every panel", root.clone(), Some("mixer"), Some(RED)),
            ("a panel scope beats the root there", scoped.clone(), Some("com.example.meter"), Some(BLUE)),
            ("and stays out of another panel", scoped.clone(), Some("mixer"), Some(RED)),
            ("the generic surface scope", json!({"scopes":{"panel":{"controls":{"slider":{"native":{"fill":"#30d158"}}}}}}), Some("mixer"), Some(GREEN)),
            ("a token paint", json!({"controls":{"slider":{"native":{"fill":"colors.accent"}}}}), None, Some(dark().colors.accent)),
        ];
        for (name, theme, panel, want) in table {
            assert_eq!(fill(theme, panel), want, "{name}");
        }
        let r = Recipes::parse(&scoped).unwrap();
        assert_eq!(r.recipe_json(None)["slider"], json!({"native":{"fill":"#ff3b30"}}));
        assert!(r.recipe_json(None)["checkbox"].as_object().unwrap().is_empty());
        let near = color::mix(dark().colors.panel, 0xffffff, 0.04);
        let faint = Recipes::parse(&json!({"controls":{"slider":{"native":{"fill":format!("#{near:06x}")}}}})).unwrap();
        assert_eq!(faint.resolve(None, &dark()).slider.fill, None);
        let d = faint.diagnostics(None, &dark());
        assert!(d.len() == 1 && d[0].starts_with("slider.native.fill"), "{d:?}");
        // A recipe-only change to the fill rethemes (tokens compare unequal).
        let a = dark().with_recipes(Arc::new(Recipes::parse(&root).unwrap()));
        assert_eq!(a.colors, dark().colors);
        assert_ne!(a, dark());
    }

    /// Scope ids (slice 2): root, then the panel's surface, then the panel.
    /// A fork docks under the built-in's id, so it takes the built-in's
    /// scopes; slotted content takes its host panel's.
    #[test]
    fn scope_ids_chain_surface_then_panel() {
        let theme = json!({"controls":{"checkbox":{"ink":"#ff3b30"}},
            "scopes":{"timeline":{"controls":{"checkbox":{"ink":"#0a84ff"}}},
                      "panel":{"controls":{"checkbox":{"on":{"ink":"#30d158"}}}},
                      "panel:timeline":{"controls":{"checkbox":{"on":{"ink":"#30d158"}}}}}});
        let table: Vec<(&str, Option<&str>, Option<u32>, Option<u32>)> = vec![
            ("window", None, Some(RED), Some(RED)),
            ("the timeline's surface, then its panel scope", Some("timeline"), Some(BLUE), Some(GREEN)),
            ("a docked panel on the generic surface", Some("mixer"), Some(RED), Some(GREEN)),
            ("an extension's own panel id", Some("com.example.meter"), Some(RED), Some(GREEN)),
            ("the inspector: no inspector scope, not the generic panel one", Some("inspector"), Some(RED), Some(RED)),
        ];
        for (name, panel, off, on) in table {
            let c = styles(theme.clone(), panel);
            let got = (c.styled(false).then(|| c.ink(false, 0)), c.styled(true).then(|| c.ink(true, 0)));
            assert_eq!(got, (off, on), "{name}");
        }
        for key in ["timeline", "inspector", "panel", "agentPanel", "viewer", "panel:x"] {
            assert_eq!(ScopeId::parse(key).unwrap().key(), key);
        }
        for key in SURFACE_SCOPES {
            assert_eq!(ScopeId::parse(key).unwrap(), ScopeId::Surface(key), "every surface id parses");
        }
        assert_eq!(ScopeId::chain("timeline"), [ScopeId::Surface("timeline"), ScopeId::Panel("timeline".into())]);
        assert_eq!(Recipes::sample_panel(&ScopeId::Surface("agentPanel")), "agent");
    }

    /// Scoped token values (the v1 timeline surface) apply to their panel
    /// only, as set (nothing derives from them), before recipes resolve.
    #[test]
    fn scoped_values_reach_their_panel_only() {
        let scoped: Scoped = [("timeline".to_owned(), vec![("colors.panel".to_owned(), 0x102030 as f64)])].into();
        let t = dark().with_scoped(Arc::new(scoped)).unwrap();
        assert_eq!(t.colors.panel, dark().colors.panel);
        let timeline = t.panel("timeline");
        assert_eq!(timeline.colors.panel, 0x102030);
        let mut expected = dark();
        expected.colors.panel = 0x102030;
        assert_eq!(timeline.colors, expected.colors, "set as given");
        assert_eq!(t.panel("mixer").colors, dark().colors);
        let bad: Scoped = [("timeline".to_owned(), vec![("colors.nope".to_owned(), 1.)])].into();
        assert!(dark().with_scoped(Arc::new(bad)).is_err());
    }
}
