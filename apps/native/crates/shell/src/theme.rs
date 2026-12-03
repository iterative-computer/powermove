//! The loaded theme's `nativePatch`, applied every time the shell builds tokens
//! (launch, appearance and accessibility changes), so a theme survives a switch
//! between light and dark and Increase Contrast is always re-applied on top
//! (`Tokens::apply_patch`).
use pm_design::{Accessibility, PatchError, Scheme, ThemeOverride, TokenSchemaEntry, Tokens};
use std::cell::RefCell;

/// Field name (`"colors.accent"`) → value, in the order the theme gave them.
pub type Patch = Vec<(String, f64)>;

thread_local! {
    /// The patch for dark and for light (a v1–3 theme has one per scheme).
    static THEME: RefCell<[Patch; 2]> = const { RefCell::new([Vec::new(), Vec::new()]) };
    /// Structured override state (mode, dark/light string tokens, custom CSS).
    static OVERRIDE: RefCell<ThemeOverride> = const { RefCell::new(ThemeOverride {
        mode: None,
        dark_tokens: std::collections::BTreeMap::new(),
        light_tokens: std::collections::BTreeMap::new(),
        custom_css: None,
    }) };
}

/// Parses the theme pipeline's output: either `{ "nativePatch": { … } }`
/// (`evaluateTheme`) or the bare field map.
pub fn parse(json: &str) -> Result<Patch, PatchError> {
    let value: serde_json::Value =
        serde_json::from_str(json).map_err(|e| PatchError(format!("theme is not JSON: {e}")))?;
    let map = value
        .get("nativePatch")
        .unwrap_or(&value)
        .as_object()
        .ok_or_else(|| PatchError("theme has no nativePatch object".into()))?;
    map.iter()
        .map(|(k, v)| {
            v.as_f64()
                .map(|n| (k.clone(), n))
                .ok_or_else(|| PatchError(format!("{k} needs a number")))
        })
        .collect()
}

/// Makes `patch` the current theme for both schemes. A patch that pm-design
/// rejects changes nothing (the previous theme stays).
pub fn set(patch: Patch) -> Result<(), PatchError> {
    set_schemes(patch.clone(), patch)
}

/// Makes `dark` and `light` the current theme, each used by windows in that
/// appearance, so switching appearance needs no new theme.
pub fn set_schemes(dark: Patch, light: Patch) -> Result<(), PatchError> {
    for (scheme, patch) in [(Scheme::Dark, &dark), (Scheme::Light, &light)] {
        Tokens::new(scheme, Accessibility::default())
            .apply_patch(patch.iter().map(|(k, v)| (k.as_str(), *v)))?;
    }
    let mut synced = OVERRIDE.with(|o| o.borrow().clone());
    synced.dark_tokens = dark
        .iter()
        .map(|(k, v)| (k.clone(), Tokens::format_token_value(k, *v)))
        .collect();
    synced.light_tokens = light
        .iter()
        .map(|(k, v)| (k.clone(), Tokens::format_token_value(k, *v)))
        .collect();
    THEME.with(|t| *t.borrow_mut() = [dark, light]);
    OVERRIDE.with(|o| *o.borrow_mut() = synced);
    Ok(())
}

/// Clears the theme (pm-design defaults).
pub fn clear() {
    THEME.with(|t| *t.borrow_mut() = [Vec::new(), Vec::new()]);
    OVERRIDE.with(|o| *o.borrow_mut() = ThemeOverride::default());
}

/// Returns the active [`ThemeOverride`] for this thread.
pub fn current_override() -> ThemeOverride {
    OVERRIDE.with(|o| o.borrow().clone())
}

/// Replaces the active [`ThemeOverride`] atomically, validating all tokens first.
pub fn set_override(override_state: ThemeOverride) -> Result<(), PatchError> {
    let dark = override_state.to_patch(Scheme::Dark)?;
    let light = override_state.to_patch(Scheme::Light)?;
    for (scheme, patch) in [(Scheme::Dark, &dark), (Scheme::Light, &light)] {
        Tokens::new(scheme, Accessibility::default())
            .apply_patch(patch.iter().map(|(k, v)| (k.as_str(), *v)))?;
    }
    THEME.with(|t| *t.borrow_mut() = [dark, light]);
    OVERRIDE.with(|o| *o.borrow_mut() = override_state);
    Ok(())
}

/// Patches token overrides atomically and updates the live thread theme.
pub fn patch_tokens<K, V>(
    scheme: Option<Scheme>,
    entries: impl IntoIterator<Item = (K, V)>,
) -> Result<ThemeOverride, PatchError>
where
    K: Into<String>,
    V: Into<String>,
{
    let mut next = current_override();
    next.patch_tokens(scheme, entries)?;
    set_override(next.clone())?;
    Ok(next)
}

/// Patches numeric token overrides atomically and updates the live thread theme.
pub fn patch_numeric<'a>(
    scheme: Option<Scheme>,
    entries: impl IntoIterator<Item = (&'a str, f64)>,
) -> Result<ThemeOverride, PatchError> {
    let mut next = current_override();
    next.patch_numeric(scheme, entries)?;
    set_override(next.clone())?;
    Ok(next)
}

/// Sets the theme mode (`"system"`, `"light"`, `"dark"`, or `None`).
pub fn set_mode(mode: Option<&str>) -> Result<ThemeOverride, PatchError> {
    let mut next = current_override();
    next.set_mode(mode)?;
    set_override(next.clone())?;
    Ok(next)
}

/// Sets or clears custom CSS on the active theme override.
pub fn set_custom_css(css: Option<String>) -> ThemeOverride {
    let mut next = current_override();
    next.set_custom_css(css);
    OVERRIDE.with(|o| *o.borrow_mut() = next.clone());
    next
}

/// Resets specific token keys or all theme overrides when `keys` is `None`.
pub fn reset_tokens(keys: Option<&[String]>) -> ThemeOverride {
    let mut next = current_override();
    next.reset_tokens(keys);
    let _ = set_override(next.clone());
    next
}

/// Applies a named theme preset (`"powermove"`, `"after-effects"`, `"premiere-pro"`, `"davinci-resolve"`).
pub fn apply_preset(id: &str) -> Result<ThemeOverride, PatchError> {
    let preset = ThemeOverride::preset(id)
        .ok_or_else(|| PatchError(format!("unknown theme preset: {id}")))?;
    set_override(preset.clone())?;
    Ok(preset)
}

/// Lists all patchable tokens along with their current effective values.
pub fn schema(scheme: Scheme, accessibility: Accessibility) -> Vec<TokenSchemaEntry> {
    let resolved = tokens(scheme, accessibility);
    resolved.schema()
}

/// Tokens for `scheme` with the current theme applied.
pub fn tokens(scheme: Scheme, accessibility: Accessibility) -> Tokens {
    let mut t = Tokens::new(scheme, accessibility);
    THEME.with(|p| {
        let p = &p.borrow()[usize::from(scheme == Scheme::Light)];
        // `set` validated the patch; a failure here would leave `t` untouched.
        let _ = t.apply_patch(p.iter().map(|(k, v)| (k.as_str(), *v)));
    });
    t
}

/// Tokens resolved using the active override's `mode` (`"dark"`/`"light"`),
/// falling back to `fallback` when `mode` is unset or `"system"`.
pub fn effective_tokens(fallback: Scheme, accessibility: Accessibility) -> Tokens {
    let scheme = current_override().effective_scheme(fallback);
    tokens(scheme, accessibility)
}

/// The current tokens as the theme pipeline's `environment.nativeTokens`
/// (`{"metrics.gap": 6, …}`), so length patches are relative to native values.
pub fn native_tokens(t: &Tokens) -> serde_json::Map<String, serde_json::Value> {
    Tokens::PATCHABLE
        .iter()
        .filter_map(|name| Some((name.to_string(), t.field(name)?.into())))
        .collect()
}

/// Loads `PM_NATIVE_THEME` (a JSON file from the theme pipeline) at launch.
/// Returns the error text when the file is unusable (logged at launch).
pub fn load_from_env() -> Option<String> {
    let path = std::env::var_os("PM_NATIVE_THEME")?;
    let result = std::fs::read_to_string(&path)
        .map_err(|e| PatchError(e.to_string()))
        .and_then(|s| parse(&s))
        .and_then(set);
    result
        .err()
        .map(|e| format!("The theme could not be loaded: {}", e.0))
}
