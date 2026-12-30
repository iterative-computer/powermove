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

    /// The refusal of a name that is no token, with the tokens it is close
    /// to ("accent" is "colors.accent"), so the next try can be right.
    pub(crate) fn unknown_token(name: &str) -> PatchError {
        let last = name.rsplit(['.', '-']).next().unwrap_or(name).to_ascii_lowercase();
        let near: Vec<&str> = Self::PATCHABLE
            .iter()
            .copied()
            .filter(|token| last.len() > 1 && token.to_ascii_lowercase().contains(&last))
            .take(12)
            .collect();
        PatchError(if near.is_empty() {
            format!("unknown token {name}; the tokens are {}", Self::PATCHABLE.join(", "))
        } else {
            format!("unknown token {name}; did you mean {}?", near.join(", "))
        })
    }

    /// Parses a string token value (`"#1D1D1D"`, `"0x2D8CEB"`, `"12"`, `"12px"`)
    /// for patchable token `name` (including friendly clip-colour aliases).
    pub fn parse_token_str(name: &str, raw: &str) -> Result<f64, PatchError> {
        let canonical = Self::canonical_token_name(name);
        if !Self::PATCHABLE.contains(&canonical) {
            return Err(Tokens::unknown_token(name));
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
                return Err(Tokens::unknown_token(name));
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

    /// A built-in theme by preset id; Powermove's own is the stock theme.
    pub fn preset(id: &str) -> Option<Self> {
        match id {
            "powermove" | "default" => Some(Self::default()),
            _ => crate::presets::section(crate::presets::canonical(id), "theme"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_effects_preset_applies_authentic_colors() {
        let preset = ThemeOverride::preset("after-effects").unwrap();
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

        // Text and video aliases override their own swatches and preserve gray.
        over.patch_tokens(
            Some(Scheme::Dark),
            [
                ("colors.clipText", "#1E5AA8"),
                ("colors.clipVideo", "#7C5BC2"),
            ],
        )
        .unwrap();
        let updated = over.resolve(Scheme::Dark, Accessibility::default()).unwrap();
        assert_eq!(updated.field("colors.clip_text"), Some(0x1E5AA8 as f64));
        assert_eq!(updated.field("colors.clip_video"), Some(0x7C5BC2 as f64));
        assert_eq!(updated.colors.labels.blue, 0x1E5AA8);
        assert_eq!(updated.colors.labels.gray, 0x3A6EC4);
        assert_eq!(updated.colors.labels.violet, 0x7C5BC2);

        // Final Cut Pro preset carries authentic clip label colours.
        let fcp = ThemeOverride::preset("final-cut-pro").unwrap()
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
