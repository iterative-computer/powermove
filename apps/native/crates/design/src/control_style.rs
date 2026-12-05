//! Developer-level UI control styling, Liquid Glass controls, protection rules,
//! truthful control inventory, and sanctioned UI component authorship types.
//!
//! Default unmodified behavior is 100% unchanged when [`ControlStyleRegistry::is_empty`]
//! is `true`. Settings, system-owned macOS chrome, and authentication / consent /
//! approval / permission / recovery / security surfaces are strictly protected and
//! excluded from any visual or structural mutation.

use crate::Tokens;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::BTreeMap;

/// Maximum nesting depth allowed for a [`UiComponentSpec`] tree.
pub const MAX_COMPONENT_DEPTH: usize = 8;

/// Maximum total node count allowed in a [`UiComponentSpec`] tree.
pub const MAX_COMPONENT_NODES: usize = 128;

/// Valid values for [`ControlStyle::variant`] and [`UiComponentSpec::variant`].
pub const VALID_CONTROL_VARIANTS: &[&str] = &[
    "default",
    "primary",
    "neutral",
    "quiet",
    "destructive",
    "accent",
    "subtle",
    "underline",
    "tab",
];

/// Valid class names accepted by `class:<kind>` style targets.
pub const VALID_CONTROL_CLASSES: &[&str] = &[
    "button",
    "iconButton",
    "segmented",
    "toggle",
    "switch",
    "checkbox",
    "slider",
    "input",
    "search",
    "select",
    "popup",
    "menu",
    "menuButton",
    "tab",
    "tabBar",
    "popover",
    "disclosure",
    "card",
    "row",
    "listItem",
    "banner",
    "progress",
    "label",
    "badge",
    "icon",
];

/// Valid surface names accepted by `surface:<surface>` style targets.
pub const VALID_CONTROL_SURFACES: &[&str] = &[
    "toolbar",
    "panelHeader",
    "statusBar",
    "inspector",
    "timeline",
    "viewer",
    "floating",
    "popover",
    "menu",
    "palette",
    "sheet",
    "sidebar",
    "webkit",
    "panel",
    "composer",
    "viewerOverlay",
    "agentPanel",
];

/// Valid named style presets accepted by [`ControlStyleRegistry::apply_preset`].
pub const VALID_CONTROL_PRESETS: &[&str] = &[
    "default",
    "after-effects",
    "flat-square",
    "liquid-glass",
    "davinci-resolve",
    "final-cut-pro",
    "premiere-pro",
    "blender",
    "capcut",
];

/// Valid target prefixes for mounting sanctioned [`UiComponentSpec`] trees.
pub const VALID_MOUNT_PREFIXES: &[&str] = &[
    "toolbar.",
    "statusBar.",
    "panelHeader.",
    "panel.",
    "floating.",
    "chrome.",
];

/// Canonical camelCase JSON keys accepted by [`ControlStyle::from_json_value`].
pub const VALID_CONTROL_STYLE_KEYS: &[&str] = &[
    "material",
    "shape",
    "radius",
    "fill",
    "hoverFill",
    "activeFill",
    "selectedFill",
    "disabledFill",
    "textColor",
    "activeTextColor",
    "mutedTextColor",
    "borderColor",
    "borderWidth",
    "accent",
    "glassTint",
    "glassOpacity",
    "opacity",
    "shadow",
    "height",
    "paddingX",
    "paddingY",
    "gap",
    "fontSize",
    "fontWeight",
    "variant",
    "hidden",
    "disabled",
];

const CONTROL_STYLE_ALIASES: &[&str] = &[
    "background",
    "hoverBackground",
    "activeBackground",
    "selectedBackground",
    "disabledBackground",
    "foreground",
    "selectedForeground",
    "hover_fill",
    "active_fill",
    "selected_fill",
    "disabled_fill",
    "text_color",
    "active_text_color",
    "muted_text_color",
    "border_color",
    "border_width",
    "glass_tint",
    "glass_opacity",
    "padding_x",
    "padding_y",
    "font_size",
    "font_weight",
];

/// Surface material requested for a UI control or container.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlMaterial {
    #[default]
    Auto,
    Flat,
    Solid,
    Raised,
    Glass,
    LiquidGlass,
    TintedGlass,
    Transparent,
}

impl ControlMaterial {
    /// Returns `true` for any glass material (`Glass`, `LiquidGlass`, `TintedGlass`).
    pub fn is_glass(self) -> bool {
        matches!(self, Self::Glass | Self::LiquidGlass | Self::TintedGlass)
    }

    /// Returns `true` for non-translucent flat/solid/transparent materials.
    pub fn is_flat_or_solid(self) -> bool {
        matches!(self, Self::Flat | Self::Solid | Self::Transparent)
    }

    /// Clamps glass materials to [`ControlMaterial::Solid`] when macOS Reduce
    /// Transparency is enabled.
    pub fn resolve_with_accessibility(self, reduce_transparency: bool) -> Self {
        if reduce_transparency && self.is_glass() {
            Self::Solid
        } else {
            self
        }
    }
}

/// Geometry shape requested for a UI control or container.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ControlShape {
    #[default]
    Auto,
    Square,
    Rounded,
    Capsule,
    Pill,
}

/// Parses `#RGB`, `#RRGGBB`, or `0xRRGGBB` into an opaque 24-bit `0xRRGGBB` integer.
pub fn parse_hex_color(raw: &str) -> Result<u32, String> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        return match hex.len() {
            6 => u32::from_str_radix(hex, 16)
                .map_err(|_| format!("Invalid #RRGGBB color {raw:?}")),
            3 => {
                let nibbles = u32::from_str_radix(hex, 16)
                    .map_err(|_| format!("Invalid #RGB color {raw:?}"))?;
                let r = (nibbles >> 8) & 0xF;
                let g = (nibbles >> 4) & 0xF;
                let b = nibbles & 0xF;
                Ok((r << 20) | (r << 16) | (g << 12) | (g << 8) | (b << 4) | b)
            }
            _ => Err(format!(
                "Color {raw:?} must be #RGB, #RRGGBB, or 0xRRGGBB"
            )),
        };
    }
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        if hex.is_empty() || hex.len() > 6 {
            return Err(format!(
                "Color {raw:?} must be an opaque 0xRRGGBB hex value"
            ));
        }
        let parsed = u32::from_str_radix(hex, 16)
            .map_err(|_| format!("Invalid 0xRRGGBB color {raw:?}"))?;
        if parsed > 0x00FF_FFFF {
            return Err(format!("Color {raw:?} exceeds 0xFFFFFF"));
        }
        return Ok(parsed);
    }
    Err(format!(
        "Color {raw:?} must be #RGB, #RRGGBB, or 0xRRGGBB"
    ))
}

/// Formats an opaque 24-bit `0xRRGGBB` integer as `"#RRGGBB"`.
pub fn format_hex_color(rgb: u32) -> String {
    format!("#{:06X}", rgb & 0x00FF_FFFF)
}

mod opt_hex_color {
    use super::*;

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawColor {
        Str(String),
        Uint(u64),
        Int(i64),
    }

    pub fn serialize<S>(value: &Option<u32>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(rgb) => serializer.serialize_some(&format_hex_color(*rgb)),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw: Option<RawColor> = Option::deserialize(deserializer)?;
        match raw {
            None => Ok(None),
            Some(RawColor::Str(s)) => parse_hex_color(&s)
                .map(Some)
                .map_err(serde::de::Error::custom),
            Some(RawColor::Uint(u)) => {
                if u <= 0x00FF_FFFF {
                    Ok(Some(u as u32))
                } else {
                    Err(serde::de::Error::custom(format!(
                        "Color integer {u} exceeds 0xFFFFFF"
                    )))
                }
            }
            Some(RawColor::Int(i)) => {
                if (0..=0x00FF_FFFF).contains(&i) {
                    Ok(Some(i as u32))
                } else {
                    Err(serde::de::Error::custom(format!(
                        "Color integer {i} must be in 0..=0xFFFFFF"
                    )))
                }
            }
        }
    }
}

/// Partial style override applied to a control, class, surface, or globally.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ControlStyle {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<ControlMaterial>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<ControlShape>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f32>,
    #[serde(
        default,
        alias = "background",
        with = "opt_hex_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub fill: Option<u32>,
    #[serde(
        default,
        alias = "hoverBackground",
        alias = "hover_fill",
        with = "opt_hex_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub hover_fill: Option<u32>,
    #[serde(
        default,
        alias = "activeBackground",
        alias = "active_fill",
        with = "opt_hex_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub active_fill: Option<u32>,
    #[serde(
        default,
        alias = "selectedBackground",
        alias = "selected_fill",
        with = "opt_hex_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub selected_fill: Option<u32>,
    #[serde(
        default,
        alias = "disabledBackground",
        alias = "disabled_fill",
        with = "opt_hex_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub disabled_fill: Option<u32>,
    #[serde(
        default,
        alias = "foreground",
        alias = "text_color",
        with = "opt_hex_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub text_color: Option<u32>,
    #[serde(
        default,
        alias = "selectedForeground",
        alias = "active_text_color",
        with = "opt_hex_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub active_text_color: Option<u32>,
    #[serde(
        default,
        alias = "muted_text_color",
        with = "opt_hex_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub muted_text_color: Option<u32>,
    #[serde(
        default,
        alias = "border_color",
        with = "opt_hex_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub border_color: Option<u32>,
    #[serde(default, alias = "border_width", skip_serializing_if = "Option::is_none")]
    pub border_width: Option<f32>,
    #[serde(default, with = "opt_hex_color", skip_serializing_if = "Option::is_none")]
    pub accent: Option<u32>,
    #[serde(
        default,
        alias = "glass_tint",
        with = "opt_hex_color",
        skip_serializing_if = "Option::is_none"
    )]
    pub glass_tint: Option<u32>,
    #[serde(default, alias = "glass_opacity", skip_serializing_if = "Option::is_none")]
    pub glass_opacity: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f32>,
    #[serde(default, alias = "padding_x", skip_serializing_if = "Option::is_none")]
    pub padding_x: Option<f32>,
    #[serde(default, alias = "padding_y", skip_serializing_if = "Option::is_none")]
    pub padding_y: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<f32>,
    #[serde(default, alias = "font_size", skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    #[serde(default, alias = "font_weight", skip_serializing_if = "Option::is_none")]
    pub font_weight: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disabled: Option<bool>,
}

fn check_range(name: &str, value: Option<f32>, min: f32, max: f32) -> Result<(), String> {
    if let Some(v) = value
        && !(v.is_finite() && (min..=max).contains(&v))
    {
        return Err(format!(
            "ControlStyle.{name} must be finite and within {min}..={max}, got {v}"
        ));
    }
    Ok(())
}

fn check_color(name: &str, value: Option<u32>) -> Result<(), String> {
    if let Some(c) = value
        && c > 0x00FF_FFFF
    {
        return Err(format!(
            "ControlStyle.{name} must be an opaque 0xRRGGBB color <= 0xFFFFFF, got 0x{c:X}"
        ));
    }
    Ok(())
}

impl ControlStyle {
    /// Returns `true` when every field in this style patch is `None`.
    pub fn is_empty(&self) -> bool {
        self.material.is_none()
            && self.shape.is_none()
            && self.radius.is_none()
            && self.fill.is_none()
            && self.hover_fill.is_none()
            && self.active_fill.is_none()
            && self.selected_fill.is_none()
            && self.disabled_fill.is_none()
            && self.text_color.is_none()
            && self.active_text_color.is_none()
            && self.muted_text_color.is_none()
            && self.border_color.is_none()
            && self.border_width.is_none()
            && self.accent.is_none()
            && self.glass_tint.is_none()
            && self.glass_opacity.is_none()
            && self.opacity.is_none()
            && self.shadow.is_none()
            && self.height.is_none()
            && self.padding_x.is_none()
            && self.padding_y.is_none()
            && self.gap.is_none()
            && self.font_size.is_none()
            && self.font_weight.is_none()
            && self.variant.is_none()
            && self.hidden.is_none()
            && self.disabled.is_none()
    }

    /// Validates numeric ranges, color bounds, and variant strings.
    pub fn validate(&self) -> Result<(), String> {
        check_range("radius", self.radius, 0.0, 32.0)?;
        check_range("borderWidth", self.border_width, 0.0, 4.0)?;
        check_range("glassOpacity", self.glass_opacity, 0.0, 1.0)?;
        if let Some(op) = self.opacity
            && !(op.is_finite() && (0.05..=1.0).contains(&op))
        {
            return Err(format!(
                "ControlStyle.opacity must be finite and within 0.05..=1.0 (values < 0.05 are rejected to prevent invisible clickjacking), got {op}"
            ));
        }
        check_range("height", self.height, 16.0, 72.0)?;
        check_range("paddingX", self.padding_x, 0.0, 32.0)?;
        check_range("paddingY", self.padding_y, 0.0, 24.0)?;
        check_range("gap", self.gap, 0.0, 32.0)?;
        check_range("fontSize", self.font_size, 9.0, 28.0)?;
        check_range("fontWeight", self.font_weight, 100.0, 900.0)?;

        check_color("fill", self.fill)?;
        check_color("hoverFill", self.hover_fill)?;
        check_color("activeFill", self.active_fill)?;
        check_color("selectedFill", self.selected_fill)?;
        check_color("disabledFill", self.disabled_fill)?;
        check_color("textColor", self.text_color)?;
        check_color("activeTextColor", self.active_text_color)?;
        check_color("mutedTextColor", self.muted_text_color)?;
        check_color("borderColor", self.border_color)?;
        check_color("accent", self.accent)?;
        check_color("glassTint", self.glass_tint)?;

        if let Some(v) = self.variant.as_deref()
            && !VALID_CONTROL_VARIANTS.contains(&v)
        {
            return Err(format!(
                "Invalid ControlStyle.variant {v:?}; valid options: {}",
                VALID_CONTROL_VARIANTS.join(", ")
            ));
        }
        Ok(())
    }

    /// Merges non-`None` fields from `patch` into `self`.
    pub fn merge_from(&mut self, patch: &ControlStyle) {
        if patch.material.is_some() {
            self.material = patch.material;
        }
        if patch.shape.is_some() {
            self.shape = patch.shape;
        }
        if patch.radius.is_some() {
            self.radius = patch.radius;
        }
        if patch.fill.is_some() {
            self.fill = patch.fill;
        }
        if patch.hover_fill.is_some() {
            self.hover_fill = patch.hover_fill;
        }
        if patch.active_fill.is_some() {
            self.active_fill = patch.active_fill;
        }
        if patch.selected_fill.is_some() {
            self.selected_fill = patch.selected_fill;
        }
        if patch.disabled_fill.is_some() {
            self.disabled_fill = patch.disabled_fill;
        }
        if patch.text_color.is_some() {
            self.text_color = patch.text_color;
        }
        if patch.active_text_color.is_some() {
            self.active_text_color = patch.active_text_color;
        }
        if patch.muted_text_color.is_some() {
            self.muted_text_color = patch.muted_text_color;
        }
        if patch.border_color.is_some() {
            self.border_color = patch.border_color;
        }
        if patch.border_width.is_some() {
            self.border_width = patch.border_width;
        }
        if patch.accent.is_some() {
            self.accent = patch.accent;
        }
        if patch.glass_tint.is_some() {
            self.glass_tint = patch.glass_tint;
        }
        if patch.glass_opacity.is_some() {
            self.glass_opacity = patch.glass_opacity;
        }
        if patch.opacity.is_some() {
            self.opacity = patch.opacity;
        }
        if patch.shadow.is_some() {
            self.shadow = patch.shadow;
        }
        if patch.height.is_some() {
            self.height = patch.height;
        }
        if patch.padding_x.is_some() {
            self.padding_x = patch.padding_x;
        }
        if patch.padding_y.is_some() {
            self.padding_y = patch.padding_y;
        }
        if patch.gap.is_some() {
            self.gap = patch.gap;
        }
        if patch.font_size.is_some() {
            self.font_size = patch.font_size;
        }
        if patch.font_weight.is_some() {
            self.font_weight = patch.font_weight;
        }
        if patch.variant.is_some() {
            self.variant = patch.variant.clone();
        }
        if patch.hidden.is_some() {
            self.hidden = patch.hidden;
        }
        if patch.disabled.is_some() {
            self.disabled = patch.disabled;
        }
    }

    /// Parses and validates a [`ControlStyle`] from JSON, rejecting unknown fields
    /// with a helpful list of valid keys.
    pub fn from_json_value(value: &Value) -> Result<Self, String> {
        let obj = value
            .as_object()
            .ok_or_else(|| "ControlStyle must be a JSON object".to_owned())?;
        for key in obj.keys() {
            if !VALID_CONTROL_STYLE_KEYS.contains(&key.as_str())
                && !CONTROL_STYLE_ALIASES.contains(&key.as_str())
            {
                return Err(format!(
                    "Unknown ControlStyle key {key:?}; valid keys: {}",
                    VALID_CONTROL_STYLE_KEYS.join(", ")
                ));
            }
        }
        let parsed: Self = serde_json::from_value(value.clone())
            .map_err(|e| format!("Invalid ControlStyle: {e}"))?;
        parsed.validate()?;
        Ok(parsed)
    }
}

/// Sanctioned component kinds available for developer-authored UI replacement
/// and mounting.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UiComponentKind {
    Row,
    Column,
    Stack,
    Group,
    Card,
    Section,
    Divider,
    Spacer,
    Button,
    IconButton,
    Segmented,
    Toggle,
    Switch,
    Checkbox,
    Slider,
    Input,
    Select,
    MenuButton,
    TabBar,
    Label,
    Badge,
    Icon,
    Progress,
}

impl UiComponentKind {
    /// All sanctioned component kind names in camelCase.
    pub const ALL_NAMES: &'static [&'static str] = &[
        "row",
        "column",
        "stack",
        "group",
        "card",
        "section",
        "divider",
        "spacer",
        "button",
        "iconButton",
        "segmented",
        "toggle",
        "switch",
        "checkbox",
        "slider",
        "input",
        "select",
        "menuButton",
        "tabBar",
        "label",
        "badge",
        "icon",
        "progress",
    ];

    /// Returns `true` when this component kind accepts pointer/keyboard interaction.
    pub fn is_interactive(self) -> bool {
        matches!(
            self,
            Self::Button
                | Self::IconButton
                | Self::Segmented
                | Self::Toggle
                | Self::Switch
                | Self::Checkbox
                | Self::Slider
                | Self::Input
                | Self::Select
                | Self::MenuButton
                | Self::TabBar
        )
    }
}

/// How a sanctioned component tree mounts onto a host slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UiMountMode {
    #[default]
    Replace,
    Append,
    Prepend,
}

impl UiMountMode {
    /// Parses `"replace"`, `"append"`, or `"prepend"` (case-insensitive).
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "replace" => Ok(Self::Replace),
            "append" => Ok(Self::Append),
            "prepend" => Ok(Self::Prepend),
            other => Err(format!(
                "Invalid mount mode {other:?}; valid options: replace, append, prepend"
            )),
        }
    }
}

/// Option entry for `Segmented`, `Select`, `MenuButton`, or `TabBar` components.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiComponentOption {
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
}

/// Recursive specification for a sanctioned developer-authored UI component tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiComponentSpec {
    pub id: String,
    pub kind: UiComponentKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<String>,
    #[serde(
        default,
        alias = "accessibility_label",
        skip_serializing_if = "Option::is_none"
    )]
    pub accessibility_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(
        default,
        alias = "command_args",
        skip_serializing_if = "Option::is_none"
    )]
    pub command_args: Option<Value>,
    #[serde(default, alias = "state_key", skip_serializing_if = "Option::is_none")]
    pub state_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<UiComponentOption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<ControlStyle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<UiComponentSpec>,
}

impl UiComponentSpec {
    /// Returns the effective accessibility label for this node (`accessibility_label`
    /// -> `label` -> `tooltip` -> `id`).
    pub fn effective_accessibility_label(&self) -> String {
        for candidate in [
            self.accessibility_label.as_deref(),
            self.label.as_deref(),
            self.tooltip.as_deref(),
            Some(self.id.as_str()),
        ] {
            if let Some(s) = candidate {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return trimmed.to_owned();
                }
            }
        }
        String::new()
    }

    /// Validates this component tree recursively (depth <= 8, total nodes <= 128,
    /// non-empty IDs, no protected targets/commands, valid nested styles).
    pub fn validate(&self) -> Result<(), String> {
        let mut nodes = 0usize;
        self.validate_node(1, &mut nodes)
    }

    fn validate_node(&self, depth: usize, total_nodes: &mut usize) -> Result<(), String> {
        if depth > MAX_COMPONENT_DEPTH {
            return Err(format!(
                "Component tree depth {depth} exceeds maximum of {MAX_COMPONENT_DEPTH}"
            ));
        }
        *total_nodes += 1;
        if *total_nodes > MAX_COMPONENT_NODES {
            return Err(format!(
                "Component tree exceeds maximum node count of {MAX_COMPONENT_NODES}"
            ));
        }
        let id = self.id.trim();
        if id.is_empty() {
            return Err("UiComponentSpec.id cannot be empty".into());
        }
        if let Some(reason) = is_protected_ui_target(id) {
            return Err(format!("Component id {id:?} is rejected: {reason}"));
        }
        if let Some(a11y) = self.accessibility_label.as_deref()
            && a11y.trim().is_empty()
        {
            return Err(format!(
                "Component {id:?} has an empty accessibilityLabel"
            ));
        }
        if self.kind.is_interactive() && self.effective_accessibility_label().is_empty() {
            return Err(format!(
                "Interactive component {id:?} requires an accessibilityLabel, label, or tooltip"
            ));
        }
        if let Some(cmd) = self.command.as_deref() {
            if cmd.trim().is_empty() {
                return Err(format!("Component {id:?} has an empty command"));
            }
            if let Some(reason) = is_protected_command(cmd) {
                return Err(format!(
                    "Component {id:?} command {cmd:?} is rejected: {reason}"
                ));
            }
        }
        if let Some(key) = self.state_key.as_deref() {
            if key.trim().is_empty() {
                return Err(format!("Component {id:?} has an empty stateKey"));
            }
            if let Some(reason) = is_protected_ui_target(key).or_else(|| is_protected_command(key))
            {
                return Err(format!(
                    "Component {id:?} stateKey {key:?} is rejected: {reason}"
                ));
            }
        }
        if let Some(args) = &self.command_args {
            validate_command_args_safe(args)?;
        }
        if let Some(v) = self.variant.as_deref()
            && !VALID_CONTROL_VARIANTS.contains(&v)
        {
            return Err(format!(
                "Invalid component variant {v:?} on {id:?}; valid options: {}",
                VALID_CONTROL_VARIANTS.join(", ")
            ));
        }
        if let Some(style) = &self.style {
            style.validate()?;
        }
        for opt in &self.options {
            let opt_id = opt.id.trim();
            if opt_id.is_empty() {
                return Err(format!("Component {id:?} option id cannot be empty"));
            }
            if opt.label.trim().is_empty() {
                return Err(format!(
                    "Component {id:?} option {opt_id:?} label cannot be empty"
                ));
            }
            if let Some(reason) = is_protected_ui_target(opt_id) {
                return Err(format!(
                    "Component {id:?} option {opt_id:?} is rejected: {reason}"
                ));
            }
            if let Some(cmd) = opt.command.as_deref()
                && let Some(reason) = is_protected_command(cmd)
            {
                return Err(format!(
                    "Component {id:?} option {opt_id:?} command {cmd:?} is rejected: {reason}"
                ));
            }
        }
        for child in &self.children {
            child.validate_node(depth + 1, total_nodes)?;
        }
        Ok(())
    }
}

fn validate_command_args_safe(value: &Value) -> Result<(), String> {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "panel" | "route" | "target" | "surface" | "window" | "command"
                ) && let Some(s) = v.as_str()
                    && let Some(reason) =
                        is_protected_ui_target(s).or_else(|| is_protected_command(s))
                {
                    return Err(format!(
                        "commandArgs.{k}={s:?} is rejected: {reason}"
                    ));
                }
                validate_command_args_safe(v)?;
            }
            Ok(())
        }
        Value::Array(arr) => {
            for item in arr {
                validate_command_args_safe(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Mounted component binding stored in [`ControlStyleRegistry::components`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiComponentMount {
    pub target: String,
    #[serde(default)]
    pub mode: UiMountMode,
    pub component: UiComponentSpec,
}

const SETTINGS_PROTECTED_REASON: &str =
    "Settings UI is permanently protected and excluded from programmatic styling or mutation";
const SYSTEM_PROTECTED_REASON: &str =
    "System-owned macOS chrome surface is protected and cannot be mutated";
const SECURITY_PROTECTED_REASON: &str =
    "Authentication, consent, approval, permission, recovery, and security surfaces are protected";

fn has_settings_segment(lower: &str) -> bool {
    for seg in lower.split(['.', ':', '/', '-', '_', ' ']) {
        let seg = seg.trim_end_matches('*');
        if seg == "settings"
            || seg == "settingswindow"
            || seg == "settingspanel"
            || seg == "settingscontrols"
            || seg == "settingsbutton"
            || seg == "opensettings"
            || seg == "showsettings"
            || seg == "appsettings"
            || seg == "preferences"
            || seg == "openpreferences"
            || seg == "showpreferences"
            || seg.starts_with("settings")
        {
            return true;
        }
    }
    lower.ends_with("settings")
}

/// Returns a human-readable protection reason if `target` refers to Settings,
/// system-owned macOS chrome, or auth/consent/approval/permission/recovery/security UI.
pub fn is_protected_ui_target(target: &str) -> Option<&'static str> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();

    if has_settings_segment(&lower) {
        return Some(SETTINGS_PROTECTED_REASON);
    }

    let stripped = lower
        .strip_prefix("class:")
        .or_else(|| lower.strip_prefix("surface:"))
        .or_else(|| lower.strip_prefix("panel:"))
        .or_else(|| lower.strip_prefix("route:"))
        .or_else(|| lower.strip_prefix("menu:"))
        .unwrap_or(lower.as_str());

    if stripped == "system"
        || stripped.starts_with("system.")
        || stripped.starts_with("system:")
        || stripped == "os"
        || stripped.starts_with("os.")
        || stripped.starts_with("os:")
        || matches!(
            stripped,
            "chrome.trafficlights"
                | "chrome.traffic_lights"
                | "chrome.traffic-lights"
                | "chrome.windowbuttons"
                | "chrome.window_buttons"
                | "chrome.window-buttons"
                | "chrome.menubar"
                | "chrome.menu_bar"
                | "chrome.menu-bar"
                | "chrome.titlebarframe"
                | "chrome.titlebar_frame"
                | "chrome.titlebar-frame"
        )
        || stripped.starts_with("chrome.trafficlights.")
        || stripped.starts_with("chrome.windowbuttons.")
        || stripped.starts_with("chrome.menubar.")
        || stripped.starts_with("chrome.titlebarframe.")
    {
        return Some(SYSTEM_PROTECTED_REASON);
    }

    const SECURITY_PREFIXES: &[&str] = &[
        "auth",
        "signin",
        "sign_in",
        "sign-in",
        "login",
        "log_in",
        "log-in",
        "consent",
        "approval",
        "permission",
        "recovery",
        "security",
        "trust",
        "keychain",
        "tcc",
    ];
    for seg in stripped.split(['.', ':', '/']) {
        let seg_clean = seg.trim_end_matches('*');
        if SECURITY_PREFIXES.contains(&seg_clean) {
            return Some(SECURITY_PROTECTED_REASON);
        }
    }

    None
}

/// Returns a human-readable protection reason if `cmd` routes to Settings or
/// security/auth/consent/approval/permission/recovery/keychain actions.
pub fn is_protected_command(cmd: &str) -> Option<&'static str> {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if has_settings_segment(&lower) {
        return Some(SETTINGS_PROTECTED_REASON);
    }
    const PROTECTED_CMDS: &[&str] = &[
        "auth",
        "signin",
        "sign_in",
        "login",
        "consent",
        "approval",
        "permission",
        "recovery",
        "security",
        "trust",
        "keychain",
        "tcc",
    ];
    for seg in lower.split(['.', ':', '/']) {
        let clean = seg.trim_end_matches('*');
        if PROTECTED_CMDS.contains(&clean) {
            return Some(SECURITY_PROTECTED_REASON);
        }
    }
    None
}

/// Concrete resolved style values ready for AppKit, GPUI, V4, and WebKit renderers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedControlStyle {
    pub has_override: bool,
    pub material: ControlMaterial,
    pub shape: ControlShape,
    pub radius: f32,
    #[serde(with = "opt_hex_color")]
    pub fill: Option<u32>,
    #[serde(with = "opt_hex_color")]
    pub hover_fill: Option<u32>,
    #[serde(with = "opt_hex_color")]
    pub active_fill: Option<u32>,
    #[serde(with = "opt_hex_color")]
    pub selected_fill: Option<u32>,
    #[serde(with = "opt_hex_color")]
    pub disabled_fill: Option<u32>,
    #[serde(with = "opt_hex_color")]
    pub text_color: Option<u32>,
    #[serde(with = "opt_hex_color")]
    pub active_text_color: Option<u32>,
    #[serde(with = "opt_hex_color")]
    pub muted_text_color: Option<u32>,
    #[serde(with = "opt_hex_color")]
    pub border_color: Option<u32>,
    pub border_width: f32,
    #[serde(with = "opt_hex_color")]
    pub accent: Option<u32>,
    #[serde(with = "opt_hex_color")]
    pub glass_tint: Option<u32>,
    pub glass_opacity: Option<f32>,
    pub opacity: f32,
    pub shadow: Option<bool>,
    pub height: Option<f32>,
    pub padding_x: Option<f32>,
    pub padding_y: Option<f32>,
    pub gap: Option<f32>,
    pub font_size: Option<f32>,
    pub font_weight: Option<f32>,
    pub variant: Option<String>,
    pub hidden: bool,
    pub disabled: bool,
    pub reduce_motion: bool,
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
}

impl ResolvedControlStyle {
    /// Returns an unmodified default style matching Powermove's stock appearance.
    pub fn unmodified(tokens: &Tokens) -> Self {
        Self {
            has_override: false,
            material: ControlMaterial::Auto,
            shape: ControlShape::Auto,
            radius: tokens.metrics.control_radius,
            fill: None,
            hover_fill: None,
            active_fill: None,
            selected_fill: None,
            disabled_fill: None,
            text_color: None,
            active_text_color: None,
            muted_text_color: None,
            border_color: None,
            border_width: 0.0,
            accent: None,
            glass_tint: None,
            glass_opacity: None,
            opacity: 1.0,
            shadow: None,
            height: None,
            padding_x: None,
            padding_y: None,
            gap: None,
            font_size: None,
            font_weight: None,
            variant: None,
            hidden: false,
            disabled: false,
            reduce_motion: tokens.accessibility.reduce_motion,
            reduce_transparency: tokens.accessibility.reduce_transparency,
            increase_contrast: tokens.accessibility.increase_contrast,
        }
    }

    /// Returns `true` when AppKit / native hosts should replace default capsule
    /// or Liquid Glass chrome with a custom flat/solid/squared appearance.
    pub fn wants_flat_native_replacement(&self) -> bool {
        self.has_override
            && (self.material.is_flat_or_solid()
                || matches!(self.shape, ControlShape::Square | ControlShape::Rounded)
                || self.fill.is_some()
                || self.border_color.is_some()
                || self.selected_fill.is_some()
                || self.active_fill.is_some())
    }
}

/// Complete registry of developer-level control style overrides and mounted
/// sanctioned components.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlStyleRegistry {
    #[serde(default, skip_serializing_if = "ControlStyle::is_empty")]
    pub global: ControlStyle,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub classes: BTreeMap<String, ControlStyle>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub surfaces: BTreeMap<String, ControlStyle>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub controls: BTreeMap<String, ControlStyle>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub components: BTreeMap<String, UiComponentMount>,
}

fn validate_style_target(target: &str) -> Result<(), String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("Control style target cannot be empty".into());
    }
    if let Some(reason) = is_protected_ui_target(trimmed) {
        return Err(reason.to_owned());
    }
    if trimmed == "global" {
        return Ok(());
    }
    if let Some(cls) = trimmed.strip_prefix("class:") {
        if !VALID_CONTROL_CLASSES.contains(&cls) {
            return Err(format!(
                "Unknown control class {cls:?}; valid classes: {}",
                VALID_CONTROL_CLASSES.join(", ")
            ));
        }
        return Ok(());
    }
    if let Some(surf) = trimmed.strip_prefix("surface:") {
        if !VALID_CONTROL_SURFACES.contains(&surf) {
            return Err(format!(
                "Unknown control surface {surf:?}; valid surfaces: {}",
                VALID_CONTROL_SURFACES.join(", ")
            ));
        }
        return Ok(());
    }
    if trimmed.contains(':') {
        let valid_colon_id = !trimmed.starts_with(':')
            && !trimmed.ends_with(':')
            && trimmed.split(':').all(|seg| !seg.trim().is_empty())
            && !trimmed.chars().any(char::is_whitespace);
        if !valid_colon_id {
            return Err(format!(
                "Invalid control target {trimmed:?}; use 'global', 'class:<kind>', 'surface:<surface>', or a control id / prefix glob"
            ));
        }
    }
    if trimmed.contains('*') {
        let Some(prefix) = trimmed.strip_suffix(".*") else {
            return Err(format!(
                "Invalid wildcard target {trimmed:?}; only prefix globs ending in '.*' (e.g. 'toolbar.*') are supported"
            ));
        };
        if prefix.is_empty() || prefix.contains('*') {
            return Err(format!(
                "Invalid wildcard target {trimmed:?}; prefix before '.*' must be non-empty without extra '*'"
            ));
        }
        if let Some(reason) = is_protected_ui_target(prefix) {
            return Err(reason.to_owned());
        }
    }
    Ok(())
}

impl ControlStyleRegistry {
    /// Returns `true` when no style overrides and no mounted components are set.
    pub fn is_empty(&self) -> bool {
        self.global.is_empty()
            && self.classes.is_empty()
            && self.surfaces.is_empty()
            && self.controls.is_empty()
            && self.components.is_empty()
    }

    /// Validates every entry, target, and mounted component tree in this registry.
    pub fn validate(&self) -> Result<(), String> {
        self.global.validate()?;
        for (cls, style) in &self.classes {
            if let Some(reason) = is_protected_ui_target(cls) {
                return Err(reason.to_owned());
            }
            if !VALID_CONTROL_CLASSES.contains(&cls.as_str()) {
                return Err(format!("Unknown control class {cls:?}"));
            }
            style.validate()?;
        }
        for (surf, style) in &self.surfaces {
            if let Some(reason) = is_protected_ui_target(surf) {
                return Err(reason.to_owned());
            }
            if !VALID_CONTROL_SURFACES.contains(&surf.as_str()) {
                return Err(format!("Unknown control surface {surf:?}"));
            }
            style.validate()?;
        }
        for (target, style) in &self.controls {
            validate_style_target(target)?;
            style.validate()?;
        }
        for (target, mount) in &self.components {
            validate_mount_target(target)?;
            if mount.target != *target {
                return Err(format!(
                    "Component mount key {target:?} does not match mount.target {:?}",
                    mount.target
                ));
            }
            mount.component.validate()?;
        }
        Ok(())
    }

    /// Validates and merges `patch` onto `target` (`"global"`, `"class:<kind>"`,
    /// `"surface:<surface>"`, exact control ID, or prefix glob `"toolbar.*"`).
    pub fn set(&mut self, target: &str, patch: ControlStyle) -> Result<(), String> {
        let trimmed = target.trim();
        validate_style_target(trimmed)?;
        patch.validate()?;

        if trimmed == "global" {
            self.global.merge_from(&patch);
            return Ok(());
        }
        if let Some(cls) = trimmed.strip_prefix("class:") {
            let entry = self.classes.entry(cls.to_owned()).or_default();
            entry.merge_from(&patch);
            if entry.is_empty() {
                self.classes.remove(cls);
            }
            return Ok(());
        }
        if let Some(surf) = trimmed.strip_prefix("surface:") {
            let entry = self.surfaces.entry(surf.to_owned()).or_default();
            entry.merge_from(&patch);
            if entry.is_empty() {
                self.surfaces.remove(surf);
            }
            return Ok(());
        }
        let entry = self.controls.entry(trimmed.to_owned()).or_default();
        entry.merge_from(&patch);
        if entry.is_empty() {
            self.controls.remove(trimmed);
        }
        Ok(())
    }

    /// Atomically validates and applies all `(target, patch)` entries; on any
    /// error the registry remains untouched.
    pub fn set_many(&mut self, entries: &BTreeMap<String, ControlStyle>) -> Result<(), String> {
        let mut next = self.clone();
        for (target, patch) in entries {
            next.set(target, patch.clone())?;
        }
        next.validate()?;
        *self = next;
        Ok(())
    }

    /// Validates and mounts a sanctioned [`UiComponentSpec`] tree onto `target`.
    pub fn mount(
        &mut self,
        target: &str,
        mode: UiMountMode,
        component: UiComponentSpec,
    ) -> Result<(), String> {
        let trimmed = target.trim();
        validate_mount_target(trimmed)?;
        component.validate()?;
        self.components.insert(
            trimmed.to_owned(),
            UiComponentMount {
                target: trimmed.to_owned(),
                mode,
                component,
            },
        );
        Ok(())
    }

    /// Removes any component mounted at `target`. Rejects protected targets.
    pub fn unmount(&mut self, target: &str) -> Result<bool, String> {
        let trimmed = target.trim();
        if trimmed.is_empty() {
            return Err("Mount target cannot be empty".into());
        }
        if let Some(reason) = is_protected_ui_target(trimmed) {
            return Err(reason.to_owned());
        }
        Ok(self.components.remove(trimmed).is_some())
    }

    /// Removes every mounted component from [`Self::components`].
    pub fn clear_components(&mut self) {
        self.components.clear();
    }

    /// Resets a specific target (`Some`) or the entire registry (`None`).
    ///
    /// Supports `"global"`, `"class:<kind>"`, `"surface:<surface>"`, exact
    /// control/mount IDs, and `.*` prefix globs (e.g. `"toolbar.*"`,
    /// `"glass.*"`, `"chrome.*"`, `"panel.*"`), clearing matching entries from
    /// both `controls` and `components`. Protected targets are rejected.
    pub fn reset(&mut self, target: Option<&str>) -> Result<(), String> {
        match target {
            None => {
                *self = Self::default();
                Ok(())
            }
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err("Reset target cannot be empty".into());
                }
                if let Some(reason) = is_protected_ui_target(trimmed) {
                    return Err(reason.to_owned());
                }
                if trimmed == "global" {
                    self.global = ControlStyle::default();
                } else if let Some(cls) = trimmed.strip_prefix("class:") {
                    self.classes.remove(cls);
                } else if let Some(surf) = trimmed.strip_prefix("surface:") {
                    self.surfaces.remove(surf);
                } else if trimmed.contains('*') {
                    let Some(prefix) = trimmed.strip_suffix(".*") else {
                        return Err(format!(
                            "Invalid wildcard target {trimmed:?}; only prefix globs ending in '.*' (e.g. 'toolbar.*') are supported"
                        ));
                    };
                    if prefix.is_empty() || prefix.contains('*') {
                        return Err(format!(
                            "Invalid wildcard target {trimmed:?}; prefix before '.*' must be non-empty without extra '*'"
                        ));
                    }
                    if let Some(reason) = is_protected_ui_target(prefix) {
                        return Err(reason.to_owned());
                    }
                    let dot_prefix = format!("{prefix}.");
                    self.controls
                        .retain(|k, _| k != trimmed && !k.starts_with(&dot_prefix));
                    self.components.retain(|k, _| !k.starts_with(&dot_prefix));
                } else {
                    self.controls.remove(trimmed);
                    self.components.remove(trimmed);
                }
                Ok(())
            }
        }
    }

    fn with_flat_preset_targets(
        &self,
        style: ControlStyle,
        extra: &[(&str, ControlStyle)],
    ) -> Result<Self, String> {
        let mut next = Self {
            components: self.components.clone(),
            ..Self::default()
        };
        for target in [
            "toolbar.*",
            "glass.*",
            "surface:panelHeader",
            "surface:statusBar",
            "surface:inspector",
            "surface:timeline",
            "surface:floating",
            "surface:popover",
            "surface:webkit",
            "class:button",
            "class:segmented",
            "class:tab",
            "class:input",
            "class:select",
            "class:popover",
            "class:menu",
        ] {
            next.set(target, style.clone())?;
        }
        for (target, patch) in extra {
            next.set(target, patch.clone())?;
        }
        next.validate()?;
        Ok(next)
    }

    /// Atomically applies a built-in control style preset: `"default"`,
    /// `"after-effects"`, `"flat-square"`, `"liquid-glass"`, `"davinci-resolve"`,
    /// `"premiere-pro"`, `"blender"`, or `"capcut"`.
    pub fn apply_preset(&mut self, name: &str) -> Result<(), String> {
        match name.trim() {
            "default" | "powermove" => {
                *self = Self::default();
                Ok(())
            }
            "after-effects" | "flat-square" => {
                let ae_style = ControlStyle {
                    material: Some(ControlMaterial::Flat),
                    shape: Some(ControlShape::Square),
                    radius: Some(2.0),
                    fill: Some(0x232323),
                    hover_fill: Some(0x2F2F2F),
                    active_fill: Some(0x2D8CEB),
                    selected_fill: Some(0x2D8CEB),
                    text_color: Some(0xD4D4D4),
                    active_text_color: Some(0xFFFFFF),
                    border_color: Some(0x383838),
                    border_width: Some(1.0),
                    shadow: Some(false),
                    ..ControlStyle::default()
                };
                *self = self.with_flat_preset_targets(ae_style, &[])?;
                Ok(())
            }
            "davinci-resolve" => {
                let resolve_style = ControlStyle {
                    material: Some(ControlMaterial::Flat),
                    shape: Some(ControlShape::Square),
                    radius: Some(2.0),
                    fill: Some(0x1F1F23),
                    hover_fill: Some(0x2C2C32),
                    active_fill: Some(0xE05252),
                    selected_fill: Some(0xE05252),
                    text_color: Some(0xD0D0D6),
                    active_text_color: Some(0xFFFFFF),
                    border_color: Some(0x34343B),
                    border_width: Some(1.0),
                    shadow: Some(false),
                    ..ControlStyle::default()
                };
                let timeline_mode = ControlStyle {
                    variant: Some("underline".into()),
                    accent: Some(0xE05252),
                    fill: Some(0x18181B),
                    selected_fill: Some(0x26262C),
                    ..ControlStyle::default()
                };
                *self = self.with_flat_preset_targets(
                    resolve_style,
                    &[("timeline:mode", timeline_mode)],
                )?;
                Ok(())
            }
            "premiere-pro" => {
                let premiere_style = ControlStyle {
                    material: Some(ControlMaterial::Flat),
                    shape: Some(ControlShape::Square),
                    radius: Some(2.0),
                    fill: Some(0x202020),
                    hover_fill: Some(0x2E2E2E),
                    active_fill: Some(0x2D8CEB),
                    selected_fill: Some(0x2D8CEB),
                    text_color: Some(0xD4D4D4),
                    active_text_color: Some(0xFFFFFF),
                    border_color: Some(0x383838),
                    border_width: Some(1.0),
                    shadow: Some(false),
                    ..ControlStyle::default()
                };
                *self = self.with_flat_preset_targets(premiere_style, &[])?;
                Ok(())
            }
            "final-cut-pro" | "fcp" | "fcpx" => {
                let fcp_style = ControlStyle {
                    material: Some(ControlMaterial::Flat),
                    shape: Some(ControlShape::Rounded),
                    radius: Some(4.0),
                    fill: Some(0x2A2A2D),
                    hover_fill: Some(0x38383C),
                    active_fill: Some(0x0A84FF),
                    selected_fill: Some(0x0A84FF),
                    text_color: Some(0xE0E0E5),
                    active_text_color: Some(0xFFFFFF),
                    border_color: Some(0x3A3A3D),
                    border_width: Some(1.0),
                    shadow: Some(false),
                    ..ControlStyle::default()
                };
                let fcp_timeline_strip = ControlStyle {
                    material: Some(ControlMaterial::Flat),
                    radius: Some(4.0),
                    fill: None,
                    border_color: Some(0x1C1C1F),
                    border_width: Some(1.0),
                    shadow: Some(false),
                    ..ControlStyle::default()
                };
                *self = self.with_flat_preset_targets(
                    fcp_style,
                    &[("glass.timelineStrip", fcp_timeline_strip)],
                )?;
                Ok(())
            }
            "blender" => {
                let blender_style = ControlStyle {
                    material: Some(ControlMaterial::Flat),
                    shape: Some(ControlShape::Rounded),
                    radius: Some(3.0),
                    fill: Some(0x282828),
                    hover_fill: Some(0x3A3A3A),
                    active_fill: Some(0x4772B3),
                    selected_fill: Some(0x4772B3),
                    text_color: Some(0xE6E6E6),
                    active_text_color: Some(0xFFFFFF),
                    border_color: Some(0x3D3D3D),
                    border_width: Some(1.0),
                    shadow: Some(false),
                    ..ControlStyle::default()
                };
                *self = self.with_flat_preset_targets(blender_style, &[])?;
                Ok(())
            }
            "capcut" => {
                let capcut_style = ControlStyle {
                    material: Some(ControlMaterial::Flat),
                    shape: Some(ControlShape::Rounded),
                    radius: Some(8.0),
                    fill: Some(0x1E1E22),
                    hover_fill: Some(0x2B2B31),
                    active_fill: Some(0x00D4C8),
                    selected_fill: Some(0x00D4C8),
                    text_color: Some(0xF0F0F4),
                    active_text_color: Some(0x0D0D10),
                    border_color: Some(0x32323A),
                    border_width: Some(1.0),
                    shadow: Some(false),
                    ..ControlStyle::default()
                };
                *self = self.with_flat_preset_targets(capcut_style, &[])?;
                Ok(())
            }
            "liquid-glass" => {
                let mut next = Self {
                    components: self.components.clone(),
                    ..Self::default()
                };
                let glass_style = ControlStyle {
                    material: Some(ControlMaterial::LiquidGlass),
                    shape: Some(ControlShape::Capsule),
                    shadow: Some(true),
                    ..ControlStyle::default()
                };
                for target in [
                    "toolbar.*",
                    "glass.*",
                    "surface:popover",
                    "surface:floating",
                ] {
                    next.set(target, glass_style.clone())?;
                }
                next.validate()?;
                *self = next;
                Ok(())
            }
            other => Err(format!(
                "Unknown control style preset {other:?}; valid presets: {}",
                VALID_CONTROL_PRESETS.join(", ")
            )),
        }
    }

    /// Resolves the final style for `(class, surface, id)` under `tokens`.
    ///
    /// Protected targets (`Settings`, system chrome, security/auth surfaces)
    /// ALWAYS short-circuit to [`ResolvedControlStyle::unmodified`].
    pub fn resolve(
        &self,
        tokens: &Tokens,
        class: &str,
        surface: &str,
        id: &str,
    ) -> ResolvedControlStyle {
        if is_protected_ui_target(id).is_some()
            || is_protected_ui_target(surface).is_some()
            || is_protected_ui_target(class).is_some()
        {
            return ResolvedControlStyle::unmodified(tokens);
        }

        let mut merged = ControlStyle::default();
        let mut has_override = false;

        if !self.global.is_empty() {
            merged.merge_from(&self.global);
            has_override = true;
        }
        if !class.is_empty()
            && let Some(style) = self.classes.get(class)
            && !style.is_empty()
        {
            merged.merge_from(style);
            has_override = true;
        }
        if !surface.is_empty()
            && let Some(style) = self.surfaces.get(surface)
            && !style.is_empty()
        {
            merged.merge_from(style);
            has_override = true;
        }

        if !id.is_empty() {
            let mut glob_matches: Vec<(&str, &ControlStyle)> = self
                .controls
                .iter()
                .filter_map(|(pattern, style)| {
                    let prefix = pattern.strip_suffix('*')?;
                    if !style.is_empty() && id.starts_with(prefix) {
                        Some((pattern.as_str(), style))
                    } else {
                        None
                    }
                })
                .collect();
            glob_matches.sort_by(|(a, _), (b, _)| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
            for (_, style) in glob_matches {
                merged.merge_from(style);
                has_override = true;
            }

            if let Some(style) = self.controls.get(id)
                && !style.is_empty()
            {
                merged.merge_from(style);
                // When glass.timelineStrip has an explicit override that omits `fill`,
                // clear any flat fill inherited from `glass.*` or `surface:timeline` so
                // per-clip label colours remain visible.
                if id == "glass.timelineStrip" && style.fill.is_none() {
                    merged.fill = None;
                }
                has_override = true;
            }
        }

        if !has_override {
            return ResolvedControlStyle::unmodified(tokens);
        }

        let material = merged
            .material
            .unwrap_or(ControlMaterial::Auto)
            .resolve_with_accessibility(tokens.accessibility.reduce_transparency);
        let shape = merged.shape.unwrap_or(ControlShape::Auto);
        let effective_height = merged.height.unwrap_or(tokens.metrics.control);
        let radius = match merged.radius {
            Some(r) => r,
            None => match shape {
                ControlShape::Square => 0.0,
                ControlShape::Capsule | ControlShape::Pill => effective_height * 0.5,
                ControlShape::Rounded | ControlShape::Auto => tokens.metrics.control_radius,
            },
        };

        let base_border_width = merged.border_width.unwrap_or(if merged.border_color.is_some() {
            tokens.metrics.border.max(1.0)
        } else {
            0.0
        });
        let border_width = if tokens.accessibility.increase_contrast {
            base_border_width.max(tokens.metrics.border.max(1.0))
        } else {
            base_border_width
        };
        let border_color = if tokens.accessibility.increase_contrast {
            merged.border_color.or(Some(tokens.colors.separator))
        } else {
            merged.border_color
        };

        ResolvedControlStyle {
            has_override: true,
            material,
            shape,
            radius,
            fill: merged.fill,
            hover_fill: merged.hover_fill,
            active_fill: merged.active_fill,
            selected_fill: merged.selected_fill,
            disabled_fill: merged.disabled_fill,
            text_color: merged.text_color,
            active_text_color: merged.active_text_color,
            muted_text_color: merged.muted_text_color,
            border_color,
            border_width,
            accent: merged.accent,
            glass_tint: merged.glass_tint,
            glass_opacity: merged.glass_opacity,
            opacity: merged.opacity.unwrap_or(1.0),
            shadow: merged.shadow,
            height: merged.height,
            padding_x: merged.padding_x,
            padding_y: merged.padding_y,
            gap: merged.gap,
            font_size: merged.font_size,
            font_weight: merged.font_weight,
            variant: merged.variant,
            hidden: merged.hidden.unwrap_or(false),
            disabled: merged.disabled.unwrap_or(false),
            reduce_motion: tokens.accessibility.reduce_motion,
            reduce_transparency: tokens.accessibility.reduce_transparency,
            increase_contrast: tokens.accessibility.increase_contrast,
        }
    }
}

fn validate_mount_target(target: &str) -> Result<(), String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("Component mount target cannot be empty".into());
    }
    if let Some(reason) = is_protected_ui_target(trimmed) {
        return Err(reason.to_owned());
    }
    if trimmed.contains('*') {
        return Err(format!(
            "Component mount target {trimmed:?} cannot use wildcards"
        ));
    }
    let Some(prefix) = VALID_MOUNT_PREFIXES
        .iter()
        .find(|p| trimmed.starts_with(**p))
    else {
        return Err(format!(
            "Unsupported component mount target {trimmed:?}; must start with one of: {}",
            VALID_MOUNT_PREFIXES.join(", ")
        ));
    };
    let suffix = &trimmed[prefix.len()..];
    if suffix.trim().is_empty() {
        return Err(format!(
            "Component mount target {trimmed:?} must specify an identifier after {prefix:?}"
        ));
    }
    Ok(())
}

/// Truthful inventory entry for a real Powermove UI control or surface.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlInventoryEntry {
    pub id: String,
    pub backend: String,
    pub class: String,
    pub surface: String,
    pub description: String,
    pub supports_liquid_glass: bool,
    pub supports_replacement: bool,
}

/// Explicit non-mutable protected surface entry reported in [`ControlInventory`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtectedSurfaceEntry {
    pub target: String,
    pub mutable: bool,
    pub reason: String,
}

/// Full truthful catalog of stylable controls, protected surfaces, and valid
/// target namespaces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlInventory {
    pub controls: Vec<ControlInventoryEntry>,
    pub protected: Vec<ProtectedSurfaceEntry>,
    pub valid_classes: Vec<String>,
    pub valid_surfaces: Vec<String>,
    pub valid_presets: Vec<String>,
    pub valid_component_kinds: Vec<String>,
    pub valid_mount_prefixes: Vec<String>,
}

fn inv(
    id: &str,
    backend: &str,
    class: &str,
    surface: &str,
    description: &str,
    supports_liquid_glass: bool,
    supports_replacement: bool,
) -> ControlInventoryEntry {
    ControlInventoryEntry {
        id: id.to_owned(),
        backend: backend.to_owned(),
        class: class.to_owned(),
        surface: surface.to_owned(),
        description: description.to_owned(),
        supports_liquid_glass,
        supports_replacement,
    }
}

fn prot(target: &str, reason: &str) -> ProtectedSurfaceEntry {
    ProtectedSurfaceEntry {
        target: target.to_owned(),
        mutable: false,
        reason: reason.to_owned(),
    }
}

impl ControlInventory {
    /// Returns the complete truthful catalog of real Powermove controls and
    /// protected surfaces.
    pub fn catalog() -> Self {
        let controls = vec![
            // AppKit toolbar
            inv("toolbar.tools", "appkit", "segmented", "toolbar", "Main editor tool selector segmented control", true, true),
            inv("toolbar.add", "appkit", "menuButton", "toolbar", "Add layer / media pull-down menu button", true, true),
            inv("toolbar.title", "appkit", "label", "toolbar", "Document title and active composition indicator", true, true),
            inv("toolbar.tasks", "appkit", "button", "toolbar", "Background tasks and render queue popover trigger", true, true),
            inv("toolbar.agent", "appkit", "button", "toolbar", "Agent assistant popover trigger", true, true),
            inv("toolbar.export", "appkit", "button", "toolbar", "Export dialog trigger button", true, true),
            inv("toolbar.panelLibrary", "appkit", "button", "toolbar", "Workspace panel library trigger button", true, true),
            inv("toolbar.ext", "appkit", "button", "toolbar", "Extension-contributed toolbar item slot", true, true),
            // AppKit Liquid Glass
            inv("glass.backdrop", "appkit-glass", "card", "panel", "Window behind-content glass backdrop material", true, false),
            inv("glass.sidebar", "appkit-glass", "card", "sidebar", "Sidebar visual effect / glass material", true, false),
            inv("glass.popover", "appkit-glass", "popover", "popover", "AppKit NSPopover Liquid Glass surface", true, false),
            inv("glass.palette", "appkit-glass", "popover", "palette", "Command palette Liquid Glass surface", true, false),
            inv("glass.menu", "appkit-glass", "menu", "menu", "Context and pull-down menu Liquid Glass surface", true, false),
            inv("glass.floating", "appkit-glass", "card", "floating", "Floating window/overlay Liquid Glass surface", true, true),
            inv("glass.toolbar", "appkit-glass", "card", "toolbar", "Window toolbar Liquid Glass chrome surface", true, false),
            inv("glass.timelineStrip", "appkit-glass", "card", "timeline", "Timeline strip / floating bar glass surface", true, false),
            // Hosted AppKit controls
            inv("native.popup", "appkit-hosted", "popup", "inspector", "Hosted NSPopUpButton control", false, true),
            inv("native.segmented", "appkit-hosted", "segmented", "inspector", "Hosted NSSegmentedControl", false, true),
            inv("native.slider", "appkit-hosted", "slider", "inspector", "Hosted NSSlider control", false, true),
            inv("native.button", "appkit-hosted", "button", "inspector", "Hosted NSButton control", false, true),
            inv("native.search", "appkit-hosted", "search", "inspector", "Hosted NSSearchField control", false, true),
            inv("native.text", "appkit-hosted", "input", "inspector", "Hosted NSTextField control", false, true),
            inv("native.well", "appkit-hosted", "button", "inspector", "Hosted NSColorWell control", false, true),
            inv("native.switch", "appkit-hosted", "switch", "inspector", "Hosted NSSwitch control", false, true),
            // GPUI Kit
            inv("kit.button", "gpui-kit", "button", "panel", "GPUI kit push button", false, true),
            inv("kit.iconButton", "gpui-kit", "iconButton", "panel", "GPUI kit icon button", false, true),
            inv("kit.switch", "gpui-kit", "switch", "panel", "GPUI kit switch toggle", false, true),
            inv("kit.checkbox", "gpui-kit", "checkbox", "panel", "GPUI kit checkbox", false, true),
            inv("kit.slider", "gpui-kit", "slider", "panel", "GPUI kit continuous slider", false, true),
            inv("kit.search", "gpui-kit", "search", "panel", "GPUI kit search input", false, true),
            inv("kit.disclosure", "gpui-kit", "disclosure", "panel", "GPUI kit collapsible section disclosure", false, true),
            inv("kit.menu", "gpui-kit", "menu", "menu", "GPUI kit popup menu surface", true, true),
            inv("kit.tooltip", "gpui-kit", "popover", "popover", "GPUI kit tooltip bubble", true, false),
            inv("kit.card", "gpui-kit", "card", "panel", "GPUI kit surface card", false, true),
            inv("kit.banner", "gpui-kit", "banner", "panel", "GPUI kit status banner", false, true),
            inv("kit.progress", "gpui-kit", "progress", "panel", "GPUI kit progress indicator", false, true),
            inv("kit.row", "gpui-kit", "row", "panel", "GPUI kit list/inspector row", false, true),
            // GPUI Workspace
            inv("chrome.panelHeader", "gpui-workspace", "tabBar", "panelHeader", "Docked panel header band and action bar", false, true),
            inv("chrome.tab", "gpui-workspace", "tab", "panelHeader", "Docked panel group tab", false, true),
            inv("chrome.floatingPanel", "gpui-workspace", "card", "floating", "Floating panel container frame and title bar", true, true),
            inv("chrome.statusBar", "gpui-workspace", "banner", "statusBar", "Bottom workspace status bar", false, true),
            inv("chrome.statusWorkspace", "gpui-workspace", "select", "statusBar", "Status bar active workspace switcher", false, true),
            inv("chrome.splitter", "gpui-workspace", "button", "panel", "Dock resize splitter handle", false, false),
            inv("chrome.topBar", "gpui-workspace", "card", "toolbar", "Custom window top chrome bar", false, true),
            inv("chrome.bottomBar", "gpui-workspace", "card", "statusBar", "Custom window bottom chrome bar", false, true),
            inv("chrome.leftRail", "gpui-workspace", "card", "sidebar", "Custom window left chrome rail", false, true),
            inv("chrome.rightRail", "gpui-workspace", "card", "sidebar", "Custom window right chrome rail", false, true),
            // V4 Surface Components
            inv("v4.button", "v4-surface", "button", "panel", "V4 declarative surface button", false, true),
            inv("v4.segmented", "v4-surface", "segmented", "panel", "V4 declarative surface segmented control", false, true),
            inv("timeline:mode", "v4-surface", "segmented", "timeline", "Timeline Layers | Tracks mode segmented toggle", false, true),
            inv("v4.slider", "v4-surface", "slider", "panel", "V4 declarative surface slider", false, true),
            inv("v4.switch", "v4-surface", "switch", "panel", "V4 declarative surface switch", false, true),
            inv("v4.checkbox", "v4-surface", "checkbox", "panel", "V4 declarative surface checkbox", false, true),
            inv("v4.input", "v4-surface", "input", "panel", "V4 declarative surface text/number input", false, true),
            inv("v4.select", "v4-surface", "select", "panel", "V4 declarative surface select dropdown", false, true),
            inv("v4.popover", "v4-surface", "popover", "popover", "V4 declarative surface popover", true, true),
            inv("v4.disclosure", "v4-surface", "disclosure", "panel", "V4 declarative surface disclosure section", false, true),
            inv("v4.listItem", "v4-surface", "listItem", "panel", "V4 declarative surface list row", false, true),
            inv("v4.toolbarItem", "v4-surface", "button", "panelHeader", "V4 declarative surface panel-header toolbar item", false, true),
            inv("v4.banner", "v4-surface", "banner", "panel", "V4 declarative surface banner", false, true),
            // WebKit Compat Host
            inv("webkit.root", "webkit-compat", "card", "webkit", "WebKit extension compat host root container", false, false),
            inv("webkit.button", "webkit-compat", "button", "webkit", "WebKit compat host button", false, true),
            inv("webkit.input", "webkit-compat", "input", "webkit", "WebKit compat host input field", false, true),
            inv("webkit.select", "webkit-compat", "select", "webkit", "WebKit compat host select control", false, true),
            inv("webkit.slider", "webkit-compat", "slider", "webkit", "WebKit compat host range slider", false, true),
            inv("webkit.tab", "webkit-compat", "tab", "webkit", "WebKit compat host tab button", false, true),
            inv("webkit.menu", "webkit-compat", "menu", "webkit", "WebKit compat host menu surface", true, true),
            inv("webkit.modal", "webkit-compat", "popover", "webkit", "WebKit compat host modal sheet", true, true),
        ];

        let protected = vec![
            prot("toolbar.settings", SETTINGS_PROTECTED_REASON),
            prot("settings.*", SETTINGS_PROTECTED_REASON),
            prot("settings.window", SETTINGS_PROTECTED_REASON),
            prot("settings.controls", SETTINGS_PROTECTED_REASON),
            prot("route.settings", SETTINGS_PROTECTED_REASON),
            prot("menu.settings", SETTINGS_PROTECTED_REASON),
            prot("system.trafficLights", SYSTEM_PROTECTED_REASON),
            prot("system.menuBar", SYSTEM_PROTECTED_REASON),
            prot("auth.signIn", SECURITY_PROTECTED_REASON),
            prot("security.consent", SECURITY_PROTECTED_REASON),
            prot("security.approval", SECURITY_PROTECTED_REASON),
            prot("security.recovery", SECURITY_PROTECTED_REASON),
            prot("security.keychain", SECURITY_PROTECTED_REASON),
        ];

        Self {
            controls,
            protected,
            valid_classes: VALID_CONTROL_CLASSES.iter().map(|s| (*s).to_owned()).collect(),
            valid_surfaces: VALID_CONTROL_SURFACES.iter().map(|s| (*s).to_owned()).collect(),
            valid_presets: VALID_CONTROL_PRESETS.iter().map(|s| (*s).to_owned()).collect(),
            valid_component_kinds: UiComponentKind::ALL_NAMES
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            valid_mount_prefixes: VALID_MOUNT_PREFIXES.iter().map(|s| (*s).to_owned()).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Accessibility, Scheme};
    use serde_json::json;

    #[test]
    fn default_registry_is_empty_and_unmodified() {
        let reg = ControlStyleRegistry::default();
        assert!(reg.is_empty());
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let resolved = reg.resolve(&tokens, "button", "toolbar", "toolbar.tools");
        assert!(!resolved.has_override);
        assert_eq!(resolved, ResolvedControlStyle::unmodified(&tokens));
        assert!(!resolved.wants_flat_native_replacement());
    }

    #[test]
    fn color_parsing_and_style_validation() {
        assert_eq!(parse_hex_color("#fff").unwrap(), 0xFFFFFF);
        assert_eq!(parse_hex_color("#2d8ceb").unwrap(), 0x2D8CEB);
        assert_eq!(parse_hex_color("0x232323").unwrap(), 0x232323);
        assert!(parse_hex_color("#12345").is_err());
        assert!(parse_hex_color("red").is_err());

        let parsed = ControlStyle::from_json_value(&json!({
            "material": "flat",
            "shape": "square",
            "radius": 2.0,
            "background": "#232323",
            "hoverBackground": "0x2F2F2F",
            "foreground": "#D4D4D4",
            "borderColor": 0x383838,
            "borderWidth": 1.0,
            "opacity": 0.95,
            "shadow": false,
            "variant": "primary"
        }))
        .unwrap();
        assert_eq!(parsed.fill, Some(0x232323));
        assert_eq!(parsed.hover_fill, Some(0x2F2F2F));
        assert_eq!(parsed.text_color, Some(0xD4D4D4));
        assert_eq!(parsed.border_color, Some(0x383838));
        let serialized = serde_json::to_value(&parsed).unwrap();
        assert_eq!(serialized["fill"], json!("#232323"));

        // Unknown fields rejected with helpful list.
        let err = ControlStyle::from_json_value(&json!({ "bogusProp": true })).unwrap_err();
        assert!(err.contains("bogusProp"), "{err}");
        assert!(err.contains("material"), "{err}");

        // Opacity < 0.05 rejected to prevent clickjacking.
        let low_op = ControlStyle::from_json_value(&json!({ "opacity": 0.01 })).unwrap_err();
        assert!(low_op.contains("0.05"), "{low_op}");

        // Out-of-range radius rejected.
        assert!(ControlStyle::from_json_value(&json!({ "radius": 64.0 })).is_err());
    }

    #[test]
    fn cascade_inheritance_and_accessibility_clamps() {
        let mut reg = ControlStyleRegistry::default();
        reg.set(
            "global",
            ControlStyle {
                opacity: Some(0.95),
                ..Default::default()
            },
        )
        .unwrap();
        reg.set(
            "class:button",
            ControlStyle {
                shape: Some(ControlShape::Rounded),
                fill: Some(0x111111),
                ..Default::default()
            },
        )
        .unwrap();
        reg.set(
            "surface:toolbar",
            ControlStyle {
                material: Some(ControlMaterial::LiquidGlass),
                ..Default::default()
            },
        )
        .unwrap();
        reg.set(
            "toolbar.*",
            ControlStyle {
                fill: Some(0x222222),
                radius: Some(4.0),
                ..Default::default()
            },
        )
        .unwrap();
        reg.set(
            "toolbar.tools",
            ControlStyle {
                shape: Some(ControlShape::Square),
                radius: Some(2.0),
                material: Some(ControlMaterial::Flat),
                ..Default::default()
            },
        )
        .unwrap();

        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let tools = reg.resolve(&tokens, "button", "toolbar", "toolbar.tools");
        assert!(tools.has_override);
        assert_eq!(tools.material, ControlMaterial::Flat);
        assert_eq!(tools.shape, ControlShape::Square);
        assert_eq!(tools.radius, 2.0);
        assert_eq!(tools.fill, Some(0x222222));
        assert_eq!(tools.opacity, 0.95);
        assert!(tools.wants_flat_native_replacement());

        let export = reg.resolve(&tokens, "button", "toolbar", "toolbar.export");
        assert_eq!(export.material, ControlMaterial::LiquidGlass);
        assert_eq!(export.fill, Some(0x222222));

        // Reduce transparency forces LiquidGlass -> Solid; increase_contrast enforces border floor.
        let a11y_tokens = Tokens::new(
            Scheme::Dark,
            Accessibility {
                reduce_transparency: true,
                increase_contrast: true,
                reduce_motion: true,
            },
        );
        let export_a11y = reg.resolve(&a11y_tokens, "button", "toolbar", "toolbar.export");
        assert_eq!(export_a11y.material, ControlMaterial::Solid);
        assert!(export_a11y.reduce_transparency);
        assert!(export_a11y.reduce_motion);
        assert!(export_a11y.increase_contrast);
        assert!(export_a11y.border_width >= 1.0);
        assert!(export_a11y.border_color.is_some());
    }

    #[test]
    fn settings_system_and_security_surfaces_are_strictly_protected() {
        let mut reg = ControlStyleRegistry::default();
        let patch = ControlStyle {
            material: Some(ControlMaterial::Flat),
            hidden: Some(true),
            ..Default::default()
        };

        for target in [
            "settings",
            "toolbar.settings",
            "settings.*",
            "settings:*",
            "settingswindow",
            "settings_window",
            "panel.settings",
            "panel:settings",
            "route.settings",
            "route:settings",
            "menu.settings",
            "surface:settings",
            "class:settings",
            "system.trafficLights",
            "system.menuBar",
            "system.menubar",
            "system.menu_bar",
            "chrome.trafficLights",
            "chrome.windowButtons",
            "chrome.menuBar",
            "chrome.titlebarFrame",
            "os.dock",
            "auth.signIn",
            "signin.modal",
            "login.form",
            "consent.dialog",
            "approval.sheet",
            "permission.camera",
            "recovery.prompt",
            "security.keychain",
            "trust.dialog",
            "keychain.item",
            "tcc.prompt",
        ] {
            assert!(
                is_protected_ui_target(target).is_some(),
                "Expected protected target: {target}"
            );
            assert!(
                reg.set(target, patch.clone()).is_err(),
                "Expected set({target}) to fail"
            );
        }
        assert!(reg.is_empty());

        // Even after applying toolbar.* glob or after-effects preset, toolbar.settings resolves unmodified.
        reg.apply_preset("after-effects").unwrap();
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let tools = reg.resolve(&tokens, "segmented", "toolbar", "toolbar.tools");
        assert!(tools.has_override);
        assert_eq!(tools.material, ControlMaterial::Flat);

        let settings_btn = reg.resolve(&tokens, "button", "toolbar", "toolbar.settings");
        assert!(!settings_btn.has_override);
        assert_eq!(settings_btn, ResolvedControlStyle::unmodified(&tokens));
        assert!(!settings_btn.wants_flat_native_replacement());
    }

    #[test]
    fn set_many_is_atomic_and_presets_work() {
        let mut reg = ControlStyleRegistry::default();
        reg.set(
            "toolbar.tools",
            ControlStyle {
                radius: Some(2.0),
                ..Default::default()
            },
        )
        .unwrap();
        let before = reg.clone();

        let mut batch = BTreeMap::new();
        batch.insert(
            "toolbar.export".to_owned(),
            ControlStyle {
                fill: Some(0x2D8CEB),
                ..Default::default()
            },
        );
        batch.insert(
            "toolbar.settings".to_owned(),
            ControlStyle {
                hidden: Some(true),
                ..Default::default()
            },
        );
        assert!(reg.set_many(&batch).is_err());
        assert_eq!(reg, before, "failed batch must leave registry untouched");

        reg.apply_preset("liquid-glass").unwrap();
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());
        let pop = reg.resolve(&tokens, "popover", "popover", "glass.popover");
        assert_eq!(pop.material, ControlMaterial::LiquidGlass);
        assert_eq!(pop.shape, ControlShape::Capsule);
        assert_eq!(pop.shadow, Some(true));

        reg.apply_preset("default").unwrap();
        assert!(reg.is_empty());
    }

    #[test]
    fn component_mount_validation_and_limits() {
        let mut reg = ControlStyleRegistry::default();
        let valid_tree = UiComponentSpec {
            id: "custom.toolsRow".into(),
            kind: UiComponentKind::Row,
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
            style: Some(ControlStyle {
                gap: Some(4.0),
                ..Default::default()
            }),
            children: vec![UiComponentSpec {
                id: "custom.exportBtn".into(),
                kind: UiComponentKind::Button,
                label: Some("Export".into()),
                icon: Some("square.and.arrow.up".into()),
                tooltip: Some("Export composition".into()),
                accessibility_label: None,
                command: Some("export.open".into()),
                command_args: None,
                state_key: Some("export.busy".into()),
                value: None,
                options: Vec::new(),
                variant: Some("primary".into()),
                style: None,
                children: Vec::new(),
            }],
        };
        assert_eq!(
            valid_tree.children[0].effective_accessibility_label(),
            "Export"
        );
        reg.mount("toolbar.ext", UiMountMode::Replace, valid_tree)
            .unwrap();
        assert!(reg.components.contains_key("toolbar.ext"));

        // Protected command rejected.
        let bad_cmd = UiComponentSpec {
            id: "evil.btn".into(),
            kind: UiComponentKind::Button,
            label: Some("Open".into()),
            icon: None,
            tooltip: None,
            accessibility_label: None,
            command: Some("openSettings".into()),
            command_args: None,
            state_key: None,
            value: None,
            options: Vec::new(),
            variant: None,
            style: None,
            children: Vec::new(),
        };
        assert!(
            reg.mount("toolbar.ext", UiMountMode::Append, bad_cmd)
                .is_err()
        );

        // Protected mount target rejected.
        let benign = UiComponentSpec {
            id: "ok.label".into(),
            kind: UiComponentKind::Label,
            label: Some("Hi".into()),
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
        };
        assert!(
            reg.mount("toolbar.settings", UiMountMode::Replace, benign.clone())
                .is_err()
        );
        assert!(
            reg.mount("panel.settings", UiMountMode::Replace, benign.clone())
                .is_err()
        );

        // Depth > 8 rejected.
        let mut deep = benign.clone();
        for i in 0..8 {
            deep = UiComponentSpec {
                id: format!("node.{i}"),
                kind: UiComponentKind::Column,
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
                children: vec![deep],
            };
        }
        assert!(deep.validate().is_err());

        // > 128 nodes rejected.
        let wide = UiComponentSpec {
            id: "wide.root".into(),
            kind: UiComponentKind::Column,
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
            children: (0..128)
                .map(|i| UiComponentSpec {
                    id: format!("leaf.{i}"),
                    ..benign.clone()
                })
                .collect(),
        };
        assert!(wide.validate().is_err());

        assert!(reg.unmount("toolbar.ext").unwrap());
        assert!(!reg.components.contains_key("toolbar.ext"));
    }

    #[test]
    fn truthful_inventory_contains_backends_and_protected_entries() {
        let inv = ControlInventory::catalog();
        assert!(inv.controls.iter().any(|c| c.id == "toolbar.tools"));
        assert!(inv.controls.iter().any(|c| c.id == "glass.popover" && c.supports_liquid_glass));
        assert!(inv.controls.iter().any(|c| c.id == "native.segmented"));
        assert!(inv.controls.iter().any(|c| c.id == "kit.button"));
        assert!(inv.controls.iter().any(|c| c.id == "chrome.panelHeader"));
        assert!(inv.controls.iter().any(|c| c.id == "v4.slider"));
        assert!(inv.controls.iter().any(|c| c.id == "webkit.modal"));
        assert!(!inv.controls.iter().any(|c| c.id == "toolbar.settings"));
        assert!(inv.controls.iter().any(|c| c.id == "chrome.topBar"));
        assert!(inv.controls.iter().any(|c| c.id == "chrome.bottomBar"));
        assert!(inv.controls.iter().any(|c| c.id == "chrome.leftRail"));
        assert!(inv.controls.iter().any(|c| c.id == "chrome.rightRail"));
        assert!(inv.controls.iter().any(|c| c.id == "timeline:mode"));
        assert!(inv.valid_mount_prefixes.iter().any(|p| p == "chrome."));
        assert!(inv.protected.iter().any(|p| p.target == "toolbar.settings" && !p.mutable));
        assert!(inv.protected.iter().any(|p| p.target == "system.trafficLights" && !p.mutable));
        assert!(inv.protected.iter().any(|p| p.target == "auth.signIn" && !p.mutable));
    }

    #[test]
    fn editor_presets_variants_colon_ids_and_chrome_mounts_validate() {
        let mut reg = ControlStyleRegistry::default();
        let tokens = Tokens::new(Scheme::Dark, Accessibility::default());

        reg.apply_preset("davinci-resolve").unwrap();
        let mode = reg.resolve(&tokens, "segmented", "timeline", "timeline:mode");
        assert!(mode.has_override);
        assert!(mode.wants_flat_native_replacement());
        assert_eq!(mode.variant.as_deref(), Some("underline"));
        assert_eq!(mode.accent, Some(0xE05252));
        assert_eq!(mode.fill, Some(0x18181B));
        assert_eq!(mode.selected_fill, Some(0x26262C));
        assert_eq!(mode.border_color, Some(0x34343B));
        assert_eq!(mode.radius, 2.0);

        for (preset, fill, active, radius) in [
            ("premiere-pro", 0x202020, 0x2D8CEB, 2.0),
            ("blender", 0x282828, 0x4772B3, 3.0),
            ("capcut", 0x1E1E22, 0x00D4C8, 8.0),
        ] {
            reg.apply_preset(preset).unwrap();
            let btn = reg.resolve(&tokens, "button", "toolbar", "toolbar.export");
            assert!(btn.has_override, "{preset}");
            assert!(btn.wants_flat_native_replacement(), "{preset}");
            assert_eq!(btn.fill, Some(fill), "{preset}");
            assert_eq!(btn.active_fill, Some(active), "{preset}");
            assert_eq!(btn.radius, radius, "{preset}");
        }

        // Final Cut Pro preset keeps flat timeline strips without forcing gray fill over clip colours.
        reg.apply_preset("final-cut-pro").unwrap();
        let fcp_strip = reg.resolve(&tokens, "glass", "timeline", "glass.timelineStrip");
        assert!(fcp_strip.has_override);
        assert_eq!(fcp_strip.material, ControlMaterial::Flat);
        assert_eq!(fcp_strip.radius, 4.0);
        assert_eq!(fcp_strip.fill, None);
        assert_eq!(fcp_strip.border_color, Some(0x1C1C1F));
        assert_eq!(fcp_strip.border_width, 1.0);
        assert_eq!(fcp_strip.shadow, Some(false));

        // Colon-separated IDs and "underline"/"tab" variants validate directly.
        reg.set(
            "timeline:mode",
            ControlStyle {
                variant: Some("tab".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            reg.resolve(&tokens, "segmented", "timeline", "timeline:mode")
                .variant
                .as_deref(),
            Some("tab")
        );
        assert!(reg.set(":bad", ControlStyle::default()).is_err());

        // Custom window chrome rail mounts validate cleanly while protected chrome remains blocked.
        let label = UiComponentSpec {
            id: "rail.label".into(),
            kind: UiComponentKind::Label,
            label: Some("Rail".into()),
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
        };
        for target in [
            "chrome.topBar",
            "chrome.bottomBar",
            "chrome.leftRail",
            "chrome.rightRail",
        ] {
            reg.mount(target, UiMountMode::Replace, label.clone()).unwrap();
        }
        assert!(
            reg.mount("chrome.trafficLights", UiMountMode::Replace, label.clone())
                .is_err()
        );

        // Prefix glob reset clears matching controls AND components while preserving others.
        reg.set(
            "toolbar.tools",
            ControlStyle {
                radius: Some(2.0),
                ..Default::default()
            },
        )
        .unwrap();
        reg.set(
            "toolbar.*",
            ControlStyle {
                fill: Some(0x232323),
                ..Default::default()
            },
        )
        .unwrap();
        reg.mount("toolbar.ext", UiMountMode::Replace, label.clone()).unwrap();
        reg.mount("panel.custom", UiMountMode::Replace, label).unwrap();
        reg.reset(Some("chrome.*")).unwrap();
        assert!(!reg.components.keys().any(|k| k.starts_with("chrome.")));
        assert!(reg.components.contains_key("toolbar.ext"));
        assert!(reg.components.contains_key("panel.custom"));

        reg.reset(Some("toolbar.*")).unwrap();
        assert!(!reg.controls.keys().any(|k| k.starts_with("toolbar.")));
        assert!(!reg.components.contains_key("toolbar.ext"));
        assert!(reg.components.contains_key("panel.custom"));

        reg.reset(Some("panel.*")).unwrap();
        assert!(!reg.components.contains_key("panel.custom"));

        reg.mount(
            "chrome.bottomBar",
            UiMountMode::Replace,
            UiComponentSpec {
                id: "rail.bottom".into(),
                kind: UiComponentKind::Label,
                label: Some("Bottom".into()),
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
            },
        )
        .unwrap();
        reg.clear_components();
        assert!(reg.components.is_empty());
    }
}
