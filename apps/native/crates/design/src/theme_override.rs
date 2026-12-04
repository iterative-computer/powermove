//! Programmatic theme overrides, schema introspection, custom CSS, and
//! built-in editor theme presets (After Effects, Premiere Pro, DaVinci Resolve).
use crate::{Accessibility, PatchError, Scheme, Tokens};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

fn deserialize_token_map<'de, D>(deserializer: D) -> Result<BTreeMap<String, String>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawTokenValue {
        Str(String),
        Int(i64),
        Uint(u64),
        Float(f64),
    }

    let raw: Option<BTreeMap<String, RawTokenValue>> = Option::deserialize(deserializer)?;
    Ok(raw
        .unwrap_or_default()
        .into_iter()
        .map(|(k, v)| {
            let s = match v {
                RawTokenValue::Str(s) => s,
                RawTokenValue::Int(i) => i.to_string(),
                RawTokenValue::Uint(u) => u.to_string(),
                RawTokenValue::Float(f) => f.to_string(),
            };
            (k, s)
        })
        .collect())
}

/// Live theme customization over [`Tokens`]: mode, per-scheme token overrides,
/// and optional custom CSS for web/extension surfaces.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThemeOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(
        default,
        alias = "darkTokens",
        deserialize_with = "deserialize_token_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub dark_tokens: BTreeMap<String, String>,
    #[serde(
        default,
        alias = "lightTokens",
        deserialize_with = "deserialize_token_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    pub light_tokens: BTreeMap<String, String>,
    #[serde(
        default,
        alias = "customCss",
        skip_serializing_if = "Option::is_none"
    )]
    pub custom_css: Option<String>,
}

/// Introspection entry for one patchable token in [`Tokens::PATCHABLE`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TokenSchemaEntry {
    pub name: String,
    pub kind: String,
    pub value: f64,
    pub formatted: String,
    pub default_dark: f64,
    pub default_light: f64,
}

impl Tokens {
    /// True when `name` addresses an opaque 0xRRGGBB colour token.
    pub fn is_color_token(name: &str) -> bool {
        name.starts_with("colors.")
    }

    /// True when `name` addresses a normalized `0.0..=1.0` opacity token.
    pub fn is_alpha_token(name: &str) -> bool {
        name.starts_with("translucency.")
    }

    /// Formats `value` canonically for `name` (`#RRGGBB` for colours, trimmed
    /// decimal for metrics/typography).
    pub fn format_token_value(name: &str, value: f64) -> String {
        if Self::is_color_token(name) {
            format!("#{:06X}", (value.clamp(0., 16_777_215.) as u32) & 0x00FF_FFFF)
        } else if value.fract() == 0. {
            format!("{}", value as i64)
        } else {
            let s = format!("{value:.4}");
            s.trim_end_matches('0').trim_end_matches('.').to_owned()
        }
    }

    /// Parses a string token value (`"#1D1D1D"`, `"0x2D8CEB"`, `"12"`, `"12px"`)
    /// for patchable token `name` (including friendly clip-colour aliases).
    pub fn parse_token_str(name: &str, raw: &str) -> Result<f64, PatchError> {
        let canonical = Self::canonical_token_name(name);
        if !Self::PATCHABLE.contains(&canonical) {
            return Err(PatchError(format!("unknown token {name}")));
        }
        let s = raw.trim();
        if Self::is_color_token(canonical) {
            if let Some(hex) = s.strip_prefix('#') {
                let parsed = match hex.len() {
                    6 => u32::from_str_radix(hex, 16)
                        .map_err(|_| PatchError(format!("{name} has invalid hex colour {raw}")))?,
                    3 => {
                        let raw_u = u32::from_str_radix(hex, 16).map_err(|_| {
                            PatchError(format!("{name} has invalid hex colour {raw}"))
                        })?;
                        let r = (raw_u >> 8) & 0xF;
                        let g = (raw_u >> 4) & 0xF;
                        let b = raw_u & 0xF;
                        (r << 20) | (r << 16) | (g << 12) | (g << 8) | (b << 4) | b
                    }
                    _ => {
                        return Err(PatchError(format!(
                            "{name} needs an opaque #RRGGBB colour, got {raw}"
                        )));
                    }
                };
                return Ok(f64::from(parsed));
            }
            if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                let parsed = u32::from_str_radix(hex, 16)
                    .map_err(|_| PatchError(format!("{name} has invalid hex colour {raw}")))?;
                if parsed > 0x00FF_FFFF {
                    return Err(PatchError(format!(
                        "{name} needs an opaque 0xRRGGBB colour, got {raw}"
                    )));
                }
                return Ok(f64::from(parsed));
            }
            let num: f64 = s
                .parse()
                .map_err(|_| PatchError(format!("{name} needs an opaque 0xRRGGBB colour")))?;
            if !((0. ..=16_777_215.).contains(&num) && num.fract() == 0.) {
                return Err(PatchError(format!(
                    "{name} needs an opaque 0xRRGGBB colour"
                )));
            }
            Ok(num)
        } else if Self::is_alpha_token(canonical) {
            let num: f64 = s
                .parse()
                .map_err(|_| PatchError(format!("{name} needs a finite opacity in 0..=1")))?;
            if !(num.is_finite() && (0. ..=1.).contains(&num)) {
                return Err(PatchError(format!(
                    "{name} needs a finite opacity in 0..=1"
                )));
            }
            Ok(num)
        } else {
            let trimmed = s.strip_suffix("px").unwrap_or(s).trim();
            let num: f64 = trimmed
                .parse()
                .map_err(|_| PatchError(format!("{name} needs a finite, non-negative size")))?;
            if !(num.is_finite() && num >= 0.) {
                return Err(PatchError(format!(
                    "{name} needs a finite, non-negative size"
                )));
            }
            Ok(num)
        }
    }

    /// Lists every patchable token along with its current value and defaults.
    pub fn schema(&self) -> Vec<TokenSchemaEntry> {
        let dark_defaults = Self::new(Scheme::Dark, self.accessibility);
        let light_defaults = Self::new(Scheme::Light, self.accessibility);
        Self::PATCHABLE
            .iter()
            .filter_map(|&name| {
                let value = self.field(name)?;
                let kind = if Self::is_color_token(name) {
                    "color"
                } else if Self::is_alpha_token(name) {
                    "opacity"
                } else {
                    "size"
                };
                Some(TokenSchemaEntry {
                    name: name.to_owned(),
                    kind: kind.to_owned(),
                    value,
                    formatted: Self::format_token_value(name, value),
                    default_dark: dark_defaults.field(name).unwrap_or(value),
                    default_light: light_defaults.field(name).unwrap_or(value),
                })
            })
            .collect()
    }
}

impl ThemeOverride {
    /// Validates and sets `mode` (`"system"`, `"light"`, `"dark"`, or `None`).
    pub fn set_mode(&mut self, mode: Option<&str>) -> Result<(), PatchError> {
        self.mode = match mode {
            None => None,
            Some(m) => {
                let normalized = m.trim().to_ascii_lowercase();
                if !matches!(normalized.as_str(), "system" | "light" | "dark") {
                    return Err(PatchError(format!(
                        "theme mode must be system, light, or dark (got {m})"
                    )));
                }
                Some(normalized)
            }
        };
        Ok(())
    }

    /// Returns the effective [`Scheme`] when `mode` forces dark/light, or
    /// `fallback` when `mode` is `None` or `"system"`.
    pub fn effective_scheme(&self, fallback: Scheme) -> Scheme {
        match self.mode.as_deref() {
            Some("dark") => Scheme::Dark,
            Some("light") => Scheme::Light,
            _ => fallback,
        }
    }

    /// Sets or clears optional custom CSS applied to web/extension views.
    pub fn set_custom_css(&mut self, css: Option<String>) {
        self.custom_css = css.filter(|s| !s.trim().is_empty());
    }

    /// Atomically validates and applies string token overrides. When `scheme`
    /// is `None`, patches both dark and light token maps.
    pub fn patch_tokens<K, V>(
        &mut self,
        scheme: Option<Scheme>,
        entries: impl IntoIterator<Item = (K, V)>,
    ) -> Result<(), PatchError>
    where
        K: Into<String>,
        V: Into<String>,
    {
        let mut parsed = Vec::new();
        for (k, v) in entries {
            let name = k.into();
            let raw = v.into();
            let num = Tokens::parse_token_str(&name, &raw)?;
            let targets = Tokens::resolve_token_targets(&name);
            if !targets.is_empty() {
                for &target in targets {
                    let canonical = Tokens::format_token_value(target, num);
                    parsed.push((target.to_owned(), num, canonical));
                }
            } else {
                let canonical = Tokens::format_token_value(&name, num);
                parsed.push((name, num, canonical));
            }
        }

        let mut next = self.clone();
        for (name, _, canonical) in &parsed {
            match scheme {
                Some(Scheme::Dark) => {
                    next.dark_tokens.insert(name.clone(), canonical.clone());
                }
                Some(Scheme::Light) => {
                    next.light_tokens.insert(name.clone(), canonical.clone());
                }
                None => {
                    next.dark_tokens.insert(name.clone(), canonical.clone());
                    next.light_tokens.insert(name.clone(), canonical.clone());
                }
            }
        }
        // Verify full token application succeeds for the targeted scheme(s).
        for s in match scheme {
            Some(s) => vec![s],
            None => vec![Scheme::Dark, Scheme::Light],
        } {
            let _ = next.resolve(s, Accessibility::default())?;
        }
        *self = next;
        Ok(())
    }

    /// Atomically validates and applies numeric token overrides.
    pub fn patch_numeric<'a>(
        &mut self,
        scheme: Option<Scheme>,
        entries: impl IntoIterator<Item = (&'a str, f64)>,
    ) -> Result<(), PatchError> {
        let mut strings = Vec::new();
        for (name, value) in entries {
            let canonical = Tokens::canonical_token_name(name);
            if !Tokens::PATCHABLE.contains(&canonical) {
                return Err(PatchError(format!("unknown token {name}")));
            }
            if Tokens::is_color_token(canonical) {
                if !((0. ..=16_777_215.).contains(&value) && value.fract() == 0.) {
                    return Err(PatchError(format!(
                        "{name} needs an opaque 0xRRGGBB colour"
                    )));
                }
            } else if Tokens::is_alpha_token(canonical) {
                if !(value.is_finite() && (0. ..=1.).contains(&value)) {
                    return Err(PatchError(format!(
                        "{name} needs a finite opacity in 0..=1"
                    )));
                }
            } else if !(value.is_finite() && value >= 0.) {
                return Err(PatchError(format!(
                    "{name} needs a finite, non-negative size"
                )));
            }
            strings.push((name.to_owned(), Tokens::format_token_value(canonical, value)));
        }
        self.patch_tokens(scheme, strings)
    }

    /// Resets either specific token keys (when `Some`) or all theme overrides
    /// (`mode`, `dark_tokens`, `light_tokens`, `custom_css`) when `None`.
    pub fn reset_tokens(&mut self, keys: Option<&[String]>) {
        match keys {
            Some(keys) => {
                for key in keys {
                    self.dark_tokens.remove(key);
                    self.light_tokens.remove(key);
                    for &target in Tokens::resolve_token_targets(key) {
                        self.dark_tokens.remove(target);
                        self.light_tokens.remove(target);
                    }
                }
            }
            None => *self = Self::default(),
        }
    }

    /// Builds the ordered numeric patch list for `scheme`.
    pub fn to_patch(&self, scheme: Scheme) -> Result<Vec<(String, f64)>, PatchError> {
        let map = match scheme {
            Scheme::Dark => &self.dark_tokens,
            Scheme::Light => &self.light_tokens,
        };
        map.iter()
            .map(|(k, v)| Tokens::parse_token_str(k, v).map(|num| (k.clone(), num)))
            .collect()
    }

    /// Applies this override onto `tokens` atomically.
    pub fn apply_to(&self, tokens: &mut Tokens) -> Result<(), PatchError> {
        let patch = self.to_patch(tokens.scheme)?;
        tokens.apply_patch(patch.iter().map(|(k, v)| (k.as_str(), *v)))
    }

    /// Resolves fresh [`Tokens`] for `(scheme, accessibility)` with this override.
    pub fn resolve(
        &self,
        scheme: Scheme,
        accessibility: Accessibility,
    ) -> Result<Tokens, PatchError> {
        let mut tokens = Tokens::new(scheme, accessibility);
        self.apply_to(&mut tokens)?;
        Ok(tokens)
    }

    /// Returns the schema of all patchable tokens with current values resolved
    /// under this override.
    pub fn schema(
        &self,
        scheme: Scheme,
        accessibility: Accessibility,
    ) -> Result<Vec<TokenSchemaEntry>, PatchError> {
        let resolved = self.resolve(self.effective_scheme(scheme), accessibility)?;
        Ok(resolved.schema())
    }

    /// Authentic Adobe After Effects dark slate/blue theme preset
    /// (`#1D1D1D` canvas, `#232323` surface, `#2D8CEB` accent, `#383838` borders).
    pub fn after_effects_preset() -> Self {
        let mut dark = BTreeMap::new();
        for (k, v) in [
            ("colors.window", "#1D1D1D"),
            ("colors.viewer", "#1D1D1D"),
            ("colors.panel", "#232323"),
            ("colors.panel_secondary", "#1D1D1D"),
            ("colors.field", "#1A1A1A"),
            ("colors.floating", "#2C2C2C"),
            ("colors.hover", "#2E2E2E"),
            ("colors.separator", "#383838"),
            ("colors.text", "#E0E0E0"),
            ("colors.secondary", "#B0B0B0"),
            ("colors.muted", "#8A8A8A"),
            ("colors.accent", "#2D8CEB"),
            ("colors.accent_text", "#5BA8F5"),
            ("colors.accent_wash", "#1E3A56"),
            ("colors.focus", "#2D8CEB"),
            ("colors.selected_fill", "#323232"),
            ("colors.timeline_selected", "#244668"),
            ("colors.timeline_selected_hover", "#2D5780"),
            ("metrics.panel_radius", "4"),
            ("metrics.control_radius", "2"),
            ("metrics.inner_radius", "2"),
            ("metrics.gap", "4"),
            ("metrics.border", "1"),
        ] {
            dark.insert(k.to_owned(), v.to_owned());
        }
        Self {
            mode: Some("dark".into()),
            dark_tokens: dark,
            light_tokens: BTreeMap::new(),
            custom_css: None,
        }
    }

    /// Adobe Premiere Pro dark slate/blue theme preset.
    pub fn premiere_pro_preset() -> Self {
        let mut dark = BTreeMap::new();
        for (k, v) in [
            ("colors.window", "#1B1B1B"),
            ("colors.viewer", "#161616"),
            ("colors.panel", "#232323"),
            ("colors.panel_secondary", "#1B1B1B"),
            ("colors.field", "#1A1A1A"),
            ("colors.floating", "#2D2D2D"),
            ("colors.separator", "#363636"),
            ("colors.accent", "#3D82E0"),
            ("colors.accent_text", "#6AA2EE"),
            ("colors.focus", "#3D82E0"),
            ("metrics.panel_radius", "4"),
            ("metrics.control_radius", "2"),
            ("metrics.gap", "4"),
        ] {
            dark.insert(k.to_owned(), v.to_owned());
        }
        Self {
            mode: Some("dark".into()),
            dark_tokens: dark,
            light_tokens: BTreeMap::new(),
            custom_css: None,
        }
    }

    /// DaVinci Resolve dark charcoal theme preset.
    pub fn davinci_resolve_preset() -> Self {
        let mut dark = BTreeMap::new();
        for (k, v) in [
            ("colors.window", "#1B1B1E"),
            ("colors.viewer", "#141417"),
            ("colors.panel", "#242428"),
            ("colors.panel_secondary", "#1D1D21"),
            ("colors.field", "#19191D"),
            ("colors.floating", "#2E2E34"),
            ("colors.separator", "#34343B"),
            ("colors.accent", "#E05252"),
            ("colors.accent_text", "#F07878"),
            ("colors.focus", "#E05252"),
            ("metrics.panel_radius", "4"),
            ("metrics.control_radius", "3"),
            ("metrics.gap", "4"),
        ] {
            dark.insert(k.to_owned(), v.to_owned());
        }
        Self {
            mode: Some("dark".into()),
            dark_tokens: dark,
            light_tokens: BTreeMap::new(),
            custom_css: None,
        }
    }

    /// Built-in Final Cut Pro dark pro studio theme preset (deep neutral grey
    /// panels, crisp dark viewer well, Apple Pro blue accent).
    pub fn final_cut_pro_preset() -> Self {
        let mut dark = BTreeMap::new();
        for (k, v) in [
            ("colors.window", "#1E1E1E"),
            ("colors.viewer", "#000000"),
            ("colors.panel", "#262626"),
            ("colors.panel_secondary", "#1E1E1E"),
            ("colors.field", "#1A1A1A"),
            ("colors.floating", "#323232"),
            ("colors.separator", "#3A3A3D"),
            ("colors.accent", "#0A84FF"),
            ("colors.accent_text", "#409CFF"),
            ("colors.focus", "#0A84FF"),
            ("colors.labels.blue", "#3A6EC4"),
            ("colors.labels.violet", "#6E4EA8"),
            ("colors.labels.green", "#3C8F52"),
            ("colors.labels.teal", "#2C8FA8"),
            ("colors.labels.orange", "#C9752B"),
            ("colors.labels.gray", "#456FA8"),
            ("metrics.panel_radius", "4"),
            ("metrics.control_radius", "4"),
            ("metrics.gap", "2"),
        ] {
            dark.insert(k.to_owned(), v.to_owned());
        }
        Self {
            mode: Some("dark".into()),
            dark_tokens: dark,
            light_tokens: BTreeMap::new(),
            custom_css: None,
        }
    }

    /// Returns a built-in theme preset by id (`"powermove"`, `"after-effects"`,
    /// `"premiere-pro"`, `"davinci-resolve"`, `"final-cut-pro"`).
    pub fn preset(id: &str) -> Option<Self> {
        match id {
            "powermove" | "default" => Some(Self::default()),
            "after-effects" => Some(Self::after_effects_preset()),
            "premiere-pro" => Some(Self::premiere_pro_preset()),
            "davinci-resolve" => Some(Self::davinci_resolve_preset()),
            "final-cut-pro" | "fcp" | "fcpx" => Some(Self::final_cut_pro_preset()),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_effects_preset_applies_authentic_colors() {
        let preset = ThemeOverride::after_effects_preset();
        let tokens = preset
            .resolve(Scheme::Dark, Accessibility::default())
            .expect("after effects theme resolves");
        assert_eq!(tokens.colors.window, 0x1D1D1D);
        assert_eq!(tokens.colors.panel, 0x232323);
        assert_eq!(tokens.colors.accent, 0x2D8CEB);
        assert_eq!(tokens.colors.separator, 0x383838);
    }

    #[test]
    fn patch_tokens_and_reset_work_atomically() {
        let mut over = ThemeOverride::default();
        over.patch_tokens(
            Some(Scheme::Dark),
            [("colors.accent", "#4C8DFF"), ("metrics.gap", "4")],
        )
        .unwrap();
        let tokens = over.resolve(Scheme::Dark, Accessibility::default()).unwrap();
        assert_eq!(tokens.colors.accent, 0x4C8DFF);
        assert_eq!(tokens.metrics.gap, 4.);

        // Invalid token does not mutate existing state.
        let before = over.clone();
        assert!(
            over.patch_tokens(
                Some(Scheme::Dark),
                [("colors.accent", "#112233"), ("colors.missing", "#000000")]
            )
            .is_err()
        );
        assert_eq!(over, before);

        // Partial key reset keeps remaining overrides.
        over.reset_tokens(Some(&["colors.accent".to_owned()]));
        assert!(!over.dark_tokens.contains_key("colors.accent"));
        assert_eq!(over.dark_tokens.get("metrics.gap").map(String::as_str), Some("4"));

        // Full reset clears everything.
        over.set_custom_css(Some(":root { --pm-accent: #4c8dff; }".into()));
        over.set_mode(Some("dark")).unwrap();
        over.reset_tokens(None);
        assert_eq!(over, ThemeOverride::default());
    }

    #[test]
    fn schema_lists_all_patchable_tokens_with_current_values() {
        let mut over = ThemeOverride::default();
        over.patch_numeric(Some(Scheme::Dark), [("colors.accent", 0x2D8CEB as f64)])
            .unwrap();
        let schema = over.schema(Scheme::Dark, Accessibility::default()).unwrap();
        assert_eq!(schema.len(), Tokens::PATCHABLE.len());
        let accent = schema.iter().find(|e| e.name == "colors.accent").unwrap();
        assert_eq!(accent.kind, "color");
        assert_eq!(accent.value, 0x2D8CEB as f64);
        assert_eq!(accent.formatted, "#2D8CEB");
    }

    #[test]
    fn clip_aliases_labels_radius_space_and_fcp_preset_patch_cleanly() {
        let mut over = ThemeOverride::default();
        over.patch_tokens(
            Some(Scheme::Dark),
            [
                ("colors.clip", "#3A6EC4"),
                ("colors.labels.violet", "#6E4EA8"),
                ("colors.clip_audio", "#3C8F52"),
                ("radius.sm", "4"),
                ("space.md", "10"),
            ],
        )
        .expect("clip aliases, labels, radius, and space patch cleanly");
        let tokens = over.resolve(Scheme::Dark, Accessibility::default()).unwrap();
        assert_eq!(tokens.colors.labels.blue, 0x3A6EC4);
        assert_eq!(tokens.colors.labels.gray, 0x3A6EC4);
        assert_eq!(tokens.colors.labels.violet, 0x6E4EA8);
        assert_eq!(tokens.colors.labels.green, 0x3C8F52);
        assert_eq!(tokens.radius.sm, 4.);
        assert_eq!(tokens.space.md, 10.);
        assert_eq!(tokens.field("colors.clip"), Some(0x3A6EC4 as f64));
        assert_eq!(tokens.field("colors.clip_audio"), Some(0x3C8F52 as f64));

        // Explicit colors.labels.blue overrides blue while preserving gray from colors.clip.
        over.patch_tokens(
            Some(Scheme::Dark),
            [
                ("colors.labels.blue", "#1E5AA8"),
                ("colors.clipText", "#7C5BC2"),
            ],
        )
        .unwrap();
        let updated = over.resolve(Scheme::Dark, Accessibility::default()).unwrap();
        assert_eq!(updated.colors.labels.blue, 0x1E5AA8);
        assert_eq!(updated.colors.labels.gray, 0x3A6EC4);
        assert_eq!(updated.colors.labels.violet, 0x7C5BC2);

        // Final Cut Pro preset carries authentic clip label colours.
        let fcp = ThemeOverride::final_cut_pro_preset()
            .resolve(Scheme::Dark, Accessibility::default())
            .expect("FCP preset resolves");
        assert_eq!(fcp.colors.labels.blue, 0x3A6EC4);
        assert_eq!(fcp.colors.labels.violet, 0x6E4EA8);
        assert_eq!(fcp.colors.labels.green, 0x3C8F52);
        assert_eq!(fcp.colors.labels.teal, 0x2C8FA8);
        assert_eq!(fcp.colors.labels.orange, 0xC9752B);
        assert_eq!(fcp.colors.labels.gray, 0x456FA8);
    }
}
