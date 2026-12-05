//! Looks: the control recipes a theme carries beside its tokens
//! (`themes.register({ controls, scopes })`), resolved here for every host
//! that draws the control. There is no other registry or file: the recipes
//! live in the theme, the theme lives in its extension's source.
//!
//! **Families** (slice 4, `ui-customization.md` §11): a family is a control
//! both hosts draw, the GPUI kit (`Kit::check`, `Kit::progress`, …) and V4's
//! drawn kit, with one mapping from each host's names to it ([`FAMILIES`]).
//! A family's paints are its [`Slot`]s, and each slot holds the stock paint
//! of both hosts ([`Slot::stock`]), so the default lives here once and each
//! host draws `Tokens::look_ink(slot, host)`: the recipe's paint where one
//! applies, else that host's stock, value for value what it drew before.
//! The families: `checkbox` (`ink`, `on.ink`), `progress` (`track`, `fill`),
//! `disclosure` (`ink`) and `row` (`selected.fill`).
//!
//! **Precedence.** A look is layers: the window-wide recipe, then its
//! `panel:<id>` scope. Each layer is resolved for the active state first
//! (`on.ink`, else `ink`), and only then do the layers fold, later wins. So a
//! scope's plain `ink` beats the root's `on.ink` while checked: a recursive
//! merge followed by one state fold would show the root's `on.ink` instead
//! (Sol's counterexample, `tests` below).
//!
//! **Floors.** A recipe paint under its floor is not drawn: the host's stock
//! paint stays and the read reports why. A control paint keeps 3:1 against
//! the panel (non-text), a selection fill keeps 4.5:1 for the text on it,
//! and a progress track has none (the fill carries the floor).
//!
//! **Native knobs** (slice 3): where the stock UI hosts a real AppKit
//! control, a recipe sets only that class's public knobs, under `native`.
//! The first is the slider's track fill (`controls.slider.native.fill` →
//! `NSSlider.trackFillColor`); with no recipe the host sets nothing and the
//! system draws its own fill. A native knob is a slot like any other, with
//! no stock paint of ours ([`Slot::stock`] is `None`).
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
/// The text contrast floor: ordinary text against what it is drawn on.
pub const TEXT_FLOOR: f32 = 4.5;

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

/// A host that draws a family: the GPUI kit (`pm_shell::kit::Kit`) or the
/// V4 renderer (`v4_view`'s drawn kit). AppKit controls take native knobs
/// (`Styles::get`), not a host paint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    Kit,
    V4,
}

/// What a recipe paint must stand against to be drawn (§0.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Floor {
    /// None: a track or ground under the affordance that carries the floor.
    None,
    /// 3:1 against `colors.panel`, the non-text floor.
    Panel,
    /// `colors.text` drawn on it keeps 4.5:1, the text floor.
    Text,
}

/// One paint a family draws, in one state: what a recipe can set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Slot {
    /// The checkbox's box ink unchecked: the outline and its wash.
    CheckboxInk,
    /// The checkbox's box ink checked: the filled box.
    CheckboxOnInk,
    /// A determinate progress bar's track.
    ProgressTrack,
    /// A determinate progress bar's travelled part.
    ProgressFill,
    /// A disclosure chevron.
    DisclosureInk,
    /// A list row's selection fill.
    RowSelectedFill,
    /// The AppKit slider's track fill (`NSSlider.trackFillColor`).
    SliderNativeFill,
}
struct SlotSpec {
    family: &'static str,
    /// The state the paint is for (`on`, `selected`), or the rest state.
    state: Option<&'static str>,
    field: &'static str,
    floor: Floor,
}
impl Slot {
    pub const ALL: [Slot; 7] = [
        Slot::CheckboxInk,
        Slot::CheckboxOnInk,
        Slot::ProgressTrack,
        Slot::ProgressFill,
        Slot::DisclosureInk,
        Slot::RowSelectedFill,
        Slot::SliderNativeFill,
    ];
    fn spec(self) -> SlotSpec {
        let s = |family, state, field, floor| SlotSpec { family, state, field, floor };
        match self {
            Slot::CheckboxInk => s("checkbox", None, "ink", Floor::Panel),
            Slot::CheckboxOnInk => s("checkbox", Some("on"), "ink", Floor::Panel),
            Slot::ProgressTrack => s("progress", None, "track", Floor::None),
            Slot::ProgressFill => s("progress", None, "fill", Floor::Panel),
            Slot::DisclosureInk => s("disclosure", None, "ink", Floor::Panel),
            Slot::RowSelectedFill => s("row", Some("selected"), "fill", Floor::Text),
            Slot::SliderNativeFill => s("slider", Some(NATIVE), "fill", Floor::Panel),
        }
    }
    /// The checkbox ink checked or not.
    pub fn checkbox_ink(on: bool) -> Slot {
        if on { Slot::CheckboxOnInk } else { Slot::CheckboxInk }
    }
    /// Family, state (`None` at rest) and field: `("checkbox", Some("on"), "ink")`.
    pub fn parts(self) -> (&'static str, Option<&'static str>, &'static str) {
        let s = self.spec();
        (s.family, s.state, s.field)
    }
    /// The path a theme writes: `checkbox.on.ink`.
    pub fn path(self) -> String {
        let s = self.spec();
        match s.state {
            Some(state) => format!("{}.{state}.{}", s.family, s.field),
            None => format!("{}.{}", s.family, s.field),
        }
    }
    /// A public AppKit knob (`native`), which the system draws when unset.
    pub fn native(self) -> bool {
        self.spec().state == Some(NATIVE)
    }
    /// What `host` draws when no recipe sets this paint: the shared family's
    /// stock, value for value what each host drew before looks. `None` for a
    /// native knob: the host sets nothing and the system draws its own.
    pub fn stock(self, host: Host, t: &Tokens) -> Option<Tint> {
        let c = &t.colors;
        let solid = Tint::solid;
        Some(match (self, host) {
            (Slot::CheckboxInk | Slot::CheckboxOnInk, Host::Kit) => solid(c.text),
            (Slot::CheckboxInk | Slot::CheckboxOnInk, Host::V4) => solid(c.secondary),
            (Slot::ProgressTrack, Host::Kit) => Tint { rgb: c.text, alpha: PROGRESS_TRACK_ALPHA },
            (Slot::ProgressTrack, Host::V4) => solid(c.field),
            (Slot::ProgressFill, _) => solid(c.accent),
            (Slot::DisclosureInk, _) => solid(c.muted),
            (Slot::RowSelectedFill, Host::Kit) => Tint { rgb: c.text, alpha: t.translucency.selected },
            (Slot::RowSelectedFill, Host::V4) => solid(c.selected_fill),
            (Slot::SliderNativeFill, _) => return None,
        })
    }
}
/// The state-like key a native control's public knobs sit under.
const NATIVE: &str = "native";
/// The kit's progress track: the text ink at this alpha.
const PROGRESS_TRACK_ALPHA: f32 = 0.12;

/// A paint as a host draws it: a colour at an alpha.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tint {
    pub rgb: u32,
    pub alpha: f32,
}
impl Tint {
    pub fn solid(rgb: u32) -> Self {
        Tint { rgb, alpha: 1. }
    }
}

/// A control family the hosts draw, and the names each host knows it by:
/// the one mapping from V4 components (`data-pm-component`) and GPUI kit
/// calls to the shared recipe.
pub struct Family {
    pub name: &'static str,
    /// V4 kit components drawn as this family.
    pub v4: &'static [&'static str],
    /// GPUI kit calls (`Kit::<name>`) drawn as this family; none for a
    /// family only a native AppKit control takes.
    pub kit: &'static [&'static str],
    /// Said after an unknown field, when the family's shape needs it.
    hint: Option<&'static str>,
}
/// Every family a recipe reaches. A family's fields and states are its
/// [`Slot`]s.
pub const FAMILIES: [Family; 5] = [
    // V4 `toggle` draws as a checkbox (panels/README.md §5.5).
    Family { name: "checkbox", v4: &["checkbox", "toggle"], kit: &["check"], hint: None },
    // V4's slider is the system's NSSlider; the kit's drawn slider is not
    // this family (it takes no native knob).
    Family {
        name: "slider",
        v4: &["slider"],
        kit: &[],
        hint: Some("A slider is the system's NSSlider: set its knobs under native (native.fill)."),
    },
    Family { name: "progress", v4: &["progress-row"], kit: &["progress"], hint: None },
    Family { name: "disclosure", v4: &["disclosure-button"], kit: &["disclosure"], hint: None },
    Family { name: "row", v4: &["list-item", "tree-item"], kit: &["row"], hint: None },
];
/// The family a V4 component draws as.
pub fn family_of_v4(component: &str) -> Option<&'static Family> {
    FAMILIES.iter().find(|f| f.v4.contains(&component))
}
/// The family a GPUI kit call draws as.
pub fn family_of_kit(call: &str) -> Option<&'static Family> {
    FAMILIES.iter().find(|f| f.kit.contains(&call))
}
fn family_names() -> String {
    FAMILIES.iter().map(|f| f.name).collect::<Vec<_>>().join(", ")
}
/// The fields a family takes in a state (`None`: at rest).
fn fields(family: &str, state: Option<&str>) -> Vec<&'static str> {
    Slot::ALL
        .iter()
        .map(|s| s.spec())
        .filter(|s| s.family == family && s.state == state)
        .map(|s| s.field)
        .collect()
}
/// The states a family takes.
fn states(family: &str) -> Vec<&'static str> {
    let mut out: Vec<_> = Slot::ALL
        .iter()
        .map(|s| s.spec())
        .filter(|s| s.family == family)
        .filter_map(|s| s.state)
        .collect();
    out.dedup();
    out
}

/// A paint's key in a layer: family, state, field.
type Key = (&'static str, Option<&'static str>, &'static str);

/// One layer of a look: the paints it sets, by family, state and field, and
/// its materials.
#[derive(Clone, Debug, Default, PartialEq)]
struct Layer {
    paints: BTreeMap<Key, Paint>,
    materials: materials::Layer,
}
impl Layer {
    /// A layer's `controls` and `materials` (a theme's root, or one scope).
    fn parse_fields(&mut self, controls: Option<&Value>, mats: Option<&Value>, at: &str) -> Result<(), String> {
        if let Some(controls) = controls.filter(|c| !c.is_null()) {
            self.paints = Layer::parse(controls, &format!("{at}controls"))?.paints;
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
            let Some(family) = FAMILIES.iter().find(|f| f.name == kind) else {
                return Err(format!("{at}: unknown control. Recipes reach: {}.", family_names()));
            };
            layer.family(family, recipe, &at)?;
        }
        Ok(layer)
    }
    fn family(&mut self, f: &Family, recipe: &Value, at: &str) -> Result<(), String> {
        let family = f.name;
        let (base, states) = (fields(family, None), states(family));
        let fields_obj = recipe.as_object().ok_or_else(|| {
            format!("{at} needs an object such as {{ {}: \"#ff3b30\" }}.", base.first().or(states.first()).unwrap_or(&"ink"))
        })?;
        let sets = || base.iter().chain(&states).copied().collect::<Vec<_>>().join(", ");
        for (field, value) in fields_obj {
            if let Some(&name) = base.iter().find(|f| *f == field) {
                self.paints.insert((family, None, name), Paint::parse(value, &format!("{at}.{name}"))?);
            } else if let Some(&state) = states.iter().find(|s| *s == field) {
                let in_state = fields(family, Some(state));
                let obj = value.as_object().ok_or_else(|| {
                    format!("{at}.{state} needs an object such as {{ {}: \"#ff3b30\" }}.", in_state[0])
                })?;
                for (field, value) in obj {
                    let Some(&name) = in_state.iter().find(|f| *f == field) else {
                        let what = if state == NATIVE { "'s native look" } else { " state" };
                        return Err(format!(
                            "{at}.{state}.{field}: unknown field. A {family}{what} sets: {}.",
                            in_state.join(", ")
                        ));
                    };
                    self.paints
                        .insert((family, Some(state), name), Paint::parse(value, &format!("{at}.{state}.{name}"))?);
                }
            } else if let Some(hint) = f.hint {
                return Err(format!("{at}.{field}: unknown field. {hint}"));
            } else {
                return Err(format!("{at}.{field}: unknown field. A {family} recipe sets: {}.", sets()));
            }
        }
        Ok(())
    }
    /// This layer's paint for a slot: the state's own field, else the
    /// family's field at rest.
    fn get(&self, slot: Slot) -> Option<&Paint> {
        let s = slot.spec();
        s.state
            .and_then(|state| self.paints.get(&(s.family, Some(state), s.field)))
            .or_else(|| self.paints.get(&(s.family, None, s.field)))
    }
    fn json(&self) -> Value {
        let mut out = serde_json::Map::new();
        for (&(family, state, field), paint) in &self.paints {
            let Value::Object(f) = out.entry(family).or_insert_with(|| Value::Object(Default::default())) else {
                unreachable!()
            };
            match state {
                None => {
                    f.insert(field.into(), paint.json());
                }
                Some(state) => {
                    let Value::Object(s) = f.entry(state).or_insert_with(|| Value::Object(Default::default())) else {
                        unreachable!()
                    };
                    s.insert(field.into(), paint.json());
                }
            }
        }
        let materials = self.materials.json();
        if materials.as_object().is_some_and(|m| !m.is_empty()) {
            out.insert("materials".into(), materials);
        }
        Value::Object(out)
    }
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
    /// The winning paint for a slot: each layer resolved for the slot's
    /// state, then the later layer wins.
    fn paint(&self, panel: Option<&str>, slot: Slot) -> Option<&Paint> {
        self.layers(panel).filter_map(|l| l.get(slot)).last()
    }
    /// Why a resolved paint is not drawn: the floor it misses, if any.
    fn below_floor(slot: Slot, c: u32, t: &Tokens) -> Option<String> {
        let (ratio, floor, against) = match slot.spec().floor {
            Floor::None => return None,
            Floor::Panel => (color::contrast(c, t.colors.panel), NON_TEXT_FLOOR, "the panel"),
            Floor::Text => (color::contrast(t.colors.text, c), TEXT_FLOOR, "the text on it"),
        };
        (ratio < floor).then(|| {
            let ground = if slot.spec().floor == Floor::Panel { t.colors.panel } else { t.colors.text };
            format!(
                "{} {} is {ratio:.2}:1 against {against} ({}); it keeps {floor}:1, so the {} draws.",
                slot.path(),
                hex(c),
                hex(ground),
                if slot.native() { "system's own" } else { "stock paint" }
            )
        })
    }
    /// What the hosts draw in `panel`, token paints resolved against `t`
    /// and paints under their floor left to the host's stock.
    pub fn resolve(&self, panel: Option<&str>, t: &Tokens) -> Styles {
        let mut out = Styles::default();
        for slot in Slot::ALL {
            out.paints[slot as usize] = self
                .paint(panel, slot)
                .map(|p| p.resolve(t))
                .filter(|&c| Self::below_floor(slot, c, t).is_none());
        }
        out.materials = materials::resolve(&self.materials(panel), t);
        out
    }
    /// Why a recipe paint in `panel` is not drawn (its contrast floor), and
    /// the materials' diagnostics.
    pub fn diagnostics(&self, panel: Option<&str>, t: &Tokens) -> Vec<String> {
        let mut out: Vec<String> = Slot::ALL
            .into_iter()
            .filter_map(|slot| Self::below_floor(slot, self.paint(panel, slot)?.resolve(t), t))
            .collect();
        out.extend(materials::diagnostics(&self.materials(panel), t));
        out
    }
    /// The recipe as the theme gave it, for the read topic: the root, or
    /// one scope's own layer.
    pub fn recipe_json(&self, scope: Option<&ScopeId>) -> Value {
        match scope {
            None => self.root.json(),
            Some(s) => self.scopes.get(s).map_or(Value::Null, Layer::json),
        }
    }
}

/// Every resolved recipe paint for one scope, by [`Slot`]: `None` where no
/// recipe applies (the host draws its stock).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Styles {
    paints: [Option<u32>; Slot::ALL.len()],
    /// The drawn surfaces' parameters (`materials`).
    pub materials: materials::Materials,
}
impl Styles {
    /// The recipe's paint for a slot, if one applies.
    pub fn get(&self, slot: Slot) -> Option<u32> {
        self.paints[slot as usize]
    }
    /// The AppKit slider's knobs.
    pub fn slider(&self) -> Slider {
        Slider { fill: self.get(Slot::SliderNativeFill) }
    }
}

/// The AppKit slider's knobs as a recipe resolves them: `None` where no
/// recipe applies, and the host leaves the knob unset (the system's own).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Slider {
    /// `trackFillColor`.
    pub fill: Option<u32>,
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
    /// What `host` draws for a drawn `slot` with these tokens: the look's
    /// paint where a recipe applies, else the host's stock. (A native knob
    /// has no stock of ours: read it with `Styles::get`.)
    pub fn look_ink(&self, slot: Slot, host: Host) -> Tint {
        debug_assert!(!slot.native(), "{slot:?} is a native knob");
        self.look.styles.get(slot).map(Tint::solid).or_else(|| slot.stock(host, self)).unwrap_or(Tint::solid(0))
    }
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
    fn styles(theme: Value, panel: Option<&str>) -> Styles {
        Recipes::parse(&theme).unwrap().resolve(panel, &dark())
    }
    /// The checkbox's (unchecked, checked) recipe ink.
    fn check(s: Styles) -> (Option<u32>, Option<u32>) {
        (s.get(Slot::CheckboxInk), s.get(Slot::CheckboxOnInk))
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
            assert_eq!(check(styles(theme, panel)), (off, on), "{name}");
        }
    }

    #[test]
    fn stock_keeps_each_hosts_own_paint() {
        let t = dark();
        assert_eq!(t.look, Look::default());
        let p = t.panel("inspector");
        assert_eq!(p.look.styles, Styles::default());
        assert_eq!(p.look_ink(Slot::CheckboxOnInk, Host::Kit), Tint::solid(t.colors.text));
        assert_eq!(p.look_ink(Slot::CheckboxOnInk, Host::V4), Tint::solid(t.colors.secondary));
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
        assert_eq!(r.resolve(None, &t).get(Slot::CheckboxInk), None);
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
        let fill = |theme: Value, panel: Option<&str>| Recipes::parse(&theme).unwrap().resolve(panel, &dark()).slider().fill;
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
        assert!(r.recipe_json(None).get("checkbox").is_none());
        let near = color::mix(dark().colors.panel, 0xffffff, 0.04);
        let faint = Recipes::parse(&json!({"controls":{"slider":{"native":{"fill":format!("#{near:06x}")}}}})).unwrap();
        assert_eq!(faint.resolve(None, &dark()).slider().fill, None);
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
            assert_eq!(check(styles(theme.clone(), panel)), (off, on), "{name}");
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

    /// Slice 4: every family's paints, as a theme writes them, resolve per
    /// slot; a family's recipe leaves the other families stock.
    #[test]
    fn families_resolve_per_slot() {
        let theme = json!({"controls":{
            "progress":{"track":"#0a84ff","fill":"#ff3b30"},
            "disclosure":{"ink":"#30d158"},
            "row":{"selected":{"fill":"#0a3d91"}}}});
        let s = styles(theme, None);
        assert_eq!(s.get(Slot::ProgressTrack), Some(BLUE));
        assert_eq!(s.get(Slot::ProgressFill), Some(RED));
        assert_eq!(s.get(Slot::DisclosureInk), Some(GREEN));
        assert_eq!(s.get(Slot::RowSelectedFill), Some(0x0a3d91));
        assert_eq!(check(s), (None, None), "the checkbox stays stock");
        // One family in a panel scope: that panel only, later wins per slot.
        let theme = json!({"controls":{"progress":{"fill":"#ff3b30"}},
            "scopes":{"panel:inspector":{"controls":{"progress":{"track":"#0a84ff"}}},
                      "panel:mixer":{"controls":{"progress":{"fill":"#30d158"}}}}});
        let inspector = styles(theme.clone(), Some("inspector"));
        assert_eq!((inspector.get(Slot::ProgressTrack), inspector.get(Slot::ProgressFill)), (Some(BLUE), Some(RED)));
        let mixer = styles(theme, Some("mixer"));
        assert_eq!((mixer.get(Slot::ProgressTrack), mixer.get(Slot::ProgressFill)), (None, Some(GREEN)));
        let theme = json!({"controls":{"row":{"selected":{"fill":"#0a3d91"}},"progress":{"fill":"#ff3b30"}}});
        assert_eq!(
            Recipes::parse(&theme).unwrap().recipe_json(None),
            json!({"progress":{"fill":"#ff3b30"},"row":{"selected":{"fill":"#0a3d91"}}})
        );
    }

    /// The shared stock: what each host drew before looks, value for value
    /// (the kit's progress track and selected row are text ink at an alpha;
    /// V4's are solid tokens). `look_ink` draws it where no recipe applies.
    #[test]
    fn each_host_keeps_its_stock_per_slot() {
        for t in [dark(), Tokens::new(Scheme::Light, Accessibility::default())] {
            let c = &t.colors;
            let table = [
                (Slot::CheckboxInk, Tint::solid(c.text), Tint::solid(c.secondary)),
                (Slot::CheckboxOnInk, Tint::solid(c.text), Tint::solid(c.secondary)),
                (Slot::ProgressTrack, Tint { rgb: c.text, alpha: 0.12 }, Tint::solid(c.field)),
                (Slot::ProgressFill, Tint::solid(c.accent), Tint::solid(c.accent)),
                (Slot::DisclosureInk, Tint::solid(c.muted), Tint::solid(c.muted)),
                (Slot::RowSelectedFill, Tint { rgb: c.text, alpha: t.translucency.selected }, Tint::solid(c.selected_fill)),
            ];
            assert_eq!(table.len(), Slot::ALL.iter().filter(|s| !s.native()).count());
            assert_eq!(Slot::SliderNativeFill.stock(Host::V4, &t), None, "a native knob is the system's");
            for (slot, kit, v4) in table {
                assert_eq!(t.look_ink(slot, Host::Kit), kit, "{slot:?}");
                assert_eq!(t.look_ink(slot, Host::V4), v4, "{slot:?}");
            }
            let red = t.clone().with_recipes(Arc::new(Recipes::parse(&json!({"controls":{"progress":{"track":"#ff3b30"}}})).unwrap()));
            assert_eq!(red.look_ink(Slot::ProgressTrack, Host::Kit), Tint::solid(RED), "a recipe paint is solid");
        }
    }

    /// The alias and role mapping: every family is named once, with at
    /// least one slot and a name in each host.
    #[test]
    fn every_family_maps_both_hosts() {
        for f in &FAMILIES {
            let native = Slot::ALL.iter().filter(|s| s.spec().family == f.name).all(|s| s.native());
            assert!(!f.v4.is_empty() && (native || !f.kit.is_empty()), "{}", f.name);
            assert!(Slot::ALL.iter().any(|s| s.spec().family == f.name), "{}", f.name);
            for v in f.v4 {
                assert_eq!(family_of_v4(v).map(|g| g.name), Some(f.name));
            }
            for k in f.kit {
                assert_eq!(family_of_kit(k).map(|g| g.name), Some(f.name));
            }
        }
        for slot in Slot::ALL {
            assert!(FAMILIES.iter().any(|f| f.name == slot.spec().family), "{slot:?}");
        }
        assert_eq!(family_of_v4("toggle").map(|f| f.name), Some("checkbox"));
        assert!(family_of_v4("push-button").is_none());
    }

    /// Floors per slot: a selection fill keeps 4.5:1 for the text on it, a
    /// control paint 3:1 against the panel, and a track has no floor.
    #[test]
    fn floors_per_slot() {
        let t = dark();
        let near_text = color::mix(t.colors.text, t.colors.panel, 0.1);
        let near_panel = color::mix(t.colors.panel, 0xffffff, 0.04);
        let theme = json!({"controls":{
            "row":{"selected":{"fill":format!("#{near_text:06x}")}},
            "progress":{"track":format!("#{near_panel:06x}"),"fill":format!("#{near_panel:06x}")}}});
        let r = Recipes::parse(&theme).unwrap();
        let s = r.resolve(None, &t);
        assert_eq!(s.get(Slot::RowSelectedFill), None, "text on the fill would not read");
        assert_eq!(s.get(Slot::ProgressFill), None, "the fill must stand off the panel");
        assert_eq!(s.get(Slot::ProgressTrack), Some(near_panel), "a track carries no floor");
        let d = r.diagnostics(None, &t);
        assert_eq!(d.len(), 2, "{d:?}");
        assert!(d.iter().any(|m| m.starts_with("row.selected.fill") && m.contains("4.5:1")), "{d:?}");
        assert!(d.iter().any(|m| m.starts_with("progress.fill") && m.contains("3:1")), "{d:?}");
    }

    #[test]
    fn family_recipes_refuse_what_they_do_not_take() {
        for (theme, says) in [
            (json!({"controls":{"progress":{"ink":"#ff0000"}}}), "A progress recipe sets: track, fill"),
            (json!({"controls":{"row":{"fill":"#ff0000"}}}), "A row recipe sets: selected"),
            (json!({"controls":{"row":{"selected":{"ink":"#ff0000"}}}}), "A row state sets: fill"),
            (json!({"controls":{"disclosure":{"on":{"ink":"#ff0000"}}}}), "A disclosure recipe sets: ink"),
            (json!({"controls":{"switch":{}}}), "Recipes reach: checkbox, slider, progress, disclosure, row"),
            (json!({"controls":{"progress":"#ff0000"}}), "needs an object"),
        ] {
            let error = Recipes::parse(&theme).unwrap_err();
            assert!(error.contains(says), "{theme}: {error}");
        }
    }
}
