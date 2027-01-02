//! What decides how the toolbar looks on both platforms: which style an item
//! has and where it comes from, and which mounted components stand where.
use super::{shared::ExtensionToolbarItem, toolbar_items::native_id};
use pm_design::{
    ControlMaterial, ControlStyleRegistry, ResolvedControlStyle, Tokens, UiComponentKind, UiComponentMount,
    UiComponentSpec,
};
use serde_json::Value;
use std::collections::BTreeSet;

/// The class a toolbar item answers to.
pub(super) fn item_class(name: &str) -> &'static str {
    match name {
        "tools" => "segmented",
        "add" => "menuButton",
        "title" => "label",
        _ => "button",
    }
}

/// Resolve each item separately. A flat Tools group must never suppress
/// neighboring glass, including the system-owned Settings item.
pub(super) fn toolbar_style(
    tokens: &Tokens,
    registry: &ControlStyleRegistry,
    declaration: Option<&[Value]>,
    class: &str,
    name: &str,
) -> ResolvedControlStyle {
    if name.eq_ignore_ascii_case("settings") {
        return ResolvedControlStyle::unmodified(tokens);
    }
    let mut style = registry.resolve(tokens, class, "toolbar", &format!("toolbar.{name}"));
    if style.material == ControlMaterial::Auto && !style.wants_flat_native_replacement() {
        let bar = registry.resolve(tokens, "card", "toolbar", "glass.toolbar");
        let declared = declaration
            .and_then(|items| items.iter().find(|i| native_id(i) == name))
            .and_then(|i| i.get("material"))
            .and_then(|v| serde_json::from_value::<ControlMaterial>(v.clone()).ok());
        let material = declared.unwrap_or_else(|| {
            if bar.hidden || bar.wants_flat_native_replacement() {
                ControlMaterial::Flat
            } else {
                bar.material
            }
        });
        if material != ControlMaterial::Auto {
            style.glass_tint = style.glass_tint.or(bar.glass_tint);
            style.glass_opacity = style.glass_opacity.or(bar.glass_opacity);
            style.default_material(material, tokens);
        }
    }
    style
}

pub(super) fn resolve_tab_style(tokens: &Tokens, registry: &ControlStyleRegistry) -> ResolvedControlStyle {
    let tab = registry.resolve(tokens, "tab", "toolbar", "toolbar.title");
    if tab.has_override {
        return tab;
    }
    registry.resolve(tokens, "label", "toolbar", "toolbar.title")
}

/// The fill of a tab or Home with a flat style.
pub(super) fn tab_fill(s: &ResolvedControlStyle, shown: bool, hovered: bool) -> Option<u32> {
    if shown {
        s.selected_fill.or(s.active_fill).or(s.fill)
    } else if hovered {
        s.hover_fill.or(s.fill)
    } else {
        s.flat_fill(None)
    }
}
/// And its title.
pub(super) fn tab_text(s: &ResolvedControlStyle, shown: bool) -> Option<u32> {
    if shown { s.active_text_color.or(s.text_color) } else { s.text_color.or(s.muted_text_color) }
}

/// How a flat toolbar button stands now.
#[derive(Clone, Copy, Default)]
pub(super) struct FlatState {
    pub enabled: bool,
    pub selected: bool,
    pub pressed: bool,
    pub hovered: bool,
    /// The accent is its stock fill (Export).
    pub accent: bool,
}
#[derive(Debug, PartialEq)]
pub(super) struct FlatLook {
    pub fill: Option<u32>,
    pub text: u32,
    pub opacity: f64,
}
pub(super) fn flat_look(style: &ResolvedControlStyle, tokens: &Tokens, state: FlatState) -> FlatLook {
    let (accent, text) = if state.accent {
        (Some(tokens.colors.accent), tokens.colors.selected_text)
    } else {
        (None, tokens.colors.text)
    };
    let fill = if !state.enabled {
        style.disabled_fill.or(style.fill)
    } else if state.selected {
        style
            .selected_fill
            .or(style.active_fill)
            .or(accent)
            .or(Some(tokens.colors.selected_fill))
    } else if state.pressed {
        style
            .active_fill
            .or(style.selected_fill)
            .or(style.hover_fill)
            .or(style.fill)
    } else if state.hovered {
        style.hover_fill.or(style.fill).or(Some(tokens.colors.hover))
    } else {
        style.flat_fill(accent)
    };
    let text = if !state.enabled {
        style.muted_text_color.unwrap_or(tokens.colors.muted)
    } else if state.selected || state.pressed {
        style.selected_text().unwrap_or(text)
    } else {
        style.text_color.unwrap_or(text)
    };
    let opacity = f64::from(style.opacity);
    FlatLook { fill, text, opacity: if state.enabled { opacity } else { opacity * 0.55 } }
}

/// Whether the person or the agent hid an extension's item, by its own name,
/// its zone's or all of theirs at once.
pub(super) fn extension_hidden(hidden: &[String], strip: &str, item: &ExtensionToolbarItem) -> bool {
    let (zone, own) = (format!("toolbar.{}", item.zone), format!("toolbar.{}", item.id));
    hidden.iter().any(|h| {
        ["toolbar.ext", "extensions", strip, &zone, &item.id, &own].iter().any(|name| h.trim().eq_ignore_ascii_case(name))
    })
}
/// Whether an extension's item is on: itself, or the panel it shows.
pub(super) fn extension_lit(item: &ExtensionToolbarItem, open_panels: &BTreeSet<String>) -> bool {
    item.active
        || item
            .state_key
            .as_deref()
            .and_then(|key| key.strip_prefix("panels."))
            .is_some_and(|panel| open_panels.contains(panel))
}

pub(super) fn zone_component_mounts<'a>(
    registry: &'a ControlStyleRegistry,
    zone: &str,
) -> Vec<&'a UiComponentMount> {
    let prefixes: &[&str] = match zone {
        "leading" => &["toolbar.leading"],
        "center" => &["toolbar.center"],
        "after-add" => &["toolbar.afterAdd", "toolbar.after-add", "toolbar.ext"],
        "trailing" => &["toolbar.trailing"],
        _ => &[],
    };
    registry
        .components
        .iter()
        .filter(|(k, _)| {
            prefixes
                .iter()
                .any(|p| *k == *p || k.starts_with(&format!("{p}.")))
        })
        .map(|(_, m)| m)
        .collect()
}

pub(crate) fn resolve_component_style(
    tokens: &Tokens,
    controls: &ControlStyleRegistry,
    kind: UiComponentKind,
    surface: &str,
    spec: &UiComponentSpec,
) -> ResolvedControlStyle {
    let mut r = controls.resolve(tokens, crate::kit::component_class(kind).1, surface, &spec.id);
    if let Some(s) = &spec.style {
        // This bar draws a component's own border as given, not thickened
        // for Increase Contrast.
        let border_width = s.border_width.unwrap_or(r.border_width);
        r.overlay(s, tokens);
        r.border_width = border_width;
        r.has_override = true;
    }
    crate::kit::component_material(&mut r, kind, tokens);
    if !r.has_override {
        r.fill = Some(tokens.colors.field);
        r.hover_fill = Some(tokens.colors.hover);
        r.selected_fill = Some(tokens.colors.selected_fill);
        r.border_color = Some(tokens.colors.hairline);
        r.border_width = tokens.metrics.border.max(1.0);
    }
    if spec.style.as_ref().is_some_and(|s| s.fill.is_some()) {
        return r;
    }
    match spec.variant.as_deref() {
        Some("accent" | "primary") => {
            r.fill = r.accent.or(Some(tokens.colors.accent));
            r.text_color = r.text_color.or(Some(tokens.colors.selected_text));
        }
        Some("destructive") => {
            r.fill = Some(tokens.colors.danger);
            r.text_color = r.text_color.or(Some(tokens.colors.selected_text));
        }
        Some("quiet" | "subtle") if !r.material.is_glass() && r.material != ControlMaterial::Solid => {
            r.material = ControlMaterial::Transparent;
            r.fill = None;
            r.border_width = 0.0;
        }
        _ => {}
    }
    r
}

/// `registry` with every control bound to a panel (`stateKey:
/// "panels.<id>"`) given whether that panel is docked as its value.
pub(super) fn bind_panel_state(
    registry: &ControlStyleRegistry,
    open: &BTreeSet<String>,
) -> ControlStyleRegistry {
    fn bind(spec: &mut UiComponentSpec, open: &BTreeSet<String>) {
        if let Some(panel) = spec.state_key.as_deref().and_then(|k| k.strip_prefix("panels.")) {
            spec.value = Some(Value::Bool(open.contains(panel)));
        }
        for child in &mut spec.children {
            bind(child, open);
        }
    }
    let mut bound = registry.clone();
    for mount in bound.components.values_mut() {
        bind(&mut mount.component, open);
    }
    bound
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_design::{Accessibility, ControlStyle, Scheme, UiMountMode};
    use serde_json::json;

    fn tokens() -> Tokens {
        Tokens::new(Scheme::Dark, Accessibility::default())
    }
    fn set(registry: &mut ControlStyleRegistry, target: &str, style: Value) {
        registry.set(target, serde_json::from_value::<ControlStyle>(style).unwrap()).unwrap();
    }

    #[test]
    fn an_items_own_style_wins_then_its_declaration_then_the_bar() {
        let t = tokens();
        let mut r = ControlStyleRegistry::default();
        let declared = [json!({"id": "add", "kind": "builtin:add", "material": "flat"})];
        let of = |r: &ControlStyleRegistry, name: &str| toolbar_style(&t, r, Some(&declared), item_class(name), name);
        assert!(!of(&r, "export").has_override, "nothing said, nothing changed");
        assert_eq!(of(&r, "add").material, ControlMaterial::Flat);
        set(&mut r, "glass.toolbar", json!({"material": "liquidGlass", "glassTint": "#3355CC", "glassOpacity": 0.3}));
        let export = of(&r, "export");
        assert_eq!((export.material, export.glass_tint), (ControlMaterial::LiquidGlass, Some(0x3355CC)));
        assert_eq!(of(&r, "add").material, ControlMaterial::Flat, "the declaration is nearer than the bar");
        set(&mut r, "toolbar.add", json!({"material": "liquidGlass"}));
        assert_eq!(of(&r, "add").material, ControlMaterial::LiquidGlass);
        assert!(!of(&r, "settings").has_override, "Settings is nobody's to style");
        r.reset(Some("toolbar.add")).unwrap();
        r.reset(Some("glass.*")).unwrap();
        assert_eq!(of(&r, "add").material, ControlMaterial::Flat);
        assert!(!of(&r, "export").has_override);
    }

    #[test]
    fn a_bar_without_its_glass_is_flat() {
        let mut r = ControlStyleRegistry::default();
        set(&mut r, "glass.toolbar", json!({"hidden": true}));
        assert!(toolbar_style(&tokens(), &r, None, "button", "export").wants_flat_native_replacement());
    }

    #[test]
    fn a_mount_stands_in_the_zone_its_target_begins_with() {
        let mut r = ControlStyleRegistry::default();
        for target in ["toolbar.leading", "toolbar.leading.b", "toolbar.afterAdd.x", "toolbar.ext", "toolbar.trailing.a", "toolbar.leadingly"] {
            let spec = serde_json::from_value(json!({"id": target, "kind": "label", "label": target})).unwrap();
            r.mount(target, UiMountMode::Append, spec).unwrap();
        }
        let of = |zone| zone_component_mounts(&r, zone).iter().map(|m| &*m.target).collect::<Vec<_>>();
        assert_eq!(of("leading"), ["toolbar.leading", "toolbar.leading.b"]);
        assert_eq!(of("center"), [""; 0]);
        assert_eq!(of("after-add"), ["toolbar.afterAdd.x", "toolbar.ext"]);
        assert_eq!(of("trailing"), ["toolbar.trailing.a"]);
    }

    #[test]
    fn a_flat_button_says_its_state() {
        let t = tokens();
        let mut r = ControlStyleRegistry::default();
        set(&mut r, "toolbar.export", json!({"material": "flat", "hoverFill": "#111111", "textColor": "#EEEEEE"}));
        let style = toolbar_style(&t, &r, None, "button", "export");
        let on = FlatState { enabled: true, ..Default::default() };
        let look = |state| flat_look(&style, &t, state);
        assert_eq!(look(on), FlatLook { fill: None, text: 0xEEEEEE, opacity: 1. });
        assert_eq!(look(FlatState { accent: true, ..on }).fill, Some(t.colors.accent));
        assert_eq!(look(FlatState { hovered: true, ..on }).fill, Some(0x111111));
        assert_eq!(look(FlatState { selected: true, ..on }).fill, Some(t.colors.selected_fill));
        assert_eq!(look(FlatState::default()), FlatLook { fill: None, text: t.colors.muted, opacity: 0.55 });
    }

    #[test]
    fn a_control_bound_to_a_panel_has_its_state() {
        let mut r = ControlStyleRegistry::default();
        let spec = json!({"id": "views", "kind": "row", "children": [
            {"id": "views.i", "kind": "toggle", "label": "Inspector", "stateKey": "panels.inspector"}]});
        r.mount("toolbar.trailing", UiMountMode::Append, serde_json::from_value(spec).unwrap()).unwrap();
        let value = |open: &[&str]| {
            let bound = bind_panel_state(&r, &open.iter().map(|id| (*id).to_owned()).collect());
            bound.components["toolbar.trailing"].component.children[0].value.clone()
        };
        assert_eq!(value(&["inspector"]), Some(json!(true)));
        assert_eq!(value(&[]), Some(json!(false)));
    }

    #[test]
    fn an_extensions_item_is_hidden_by_any_of_its_names() {
        let item = ExtensionToolbarItem { id: "snap".into(), zone: "leading".into(), ..Default::default() };
        for name in ["snap", "toolbar.snap", "extensions", "toolbar.ext", "toolbar.leading", " extToolbarLeading "] {
            assert!(extension_hidden(&[name.into()], "extToolbarLeading", &item), "{name}");
        }
        assert!(!extension_hidden(&["toolbar.trailing".into()], "extToolbarLeading", &item));
    }
}
