//! A window's look as tokens: the patches, scoped values and control
//! recipes of the theme it shows, rebuilt on every token build (launch,
//! appearance and accessibility changes), so a theme survives a switch
//! between light and dark and Increase Contrast is always re-applied on top
//! (`Tokens::apply_patch`).
//!
//! There is one way in (`ui-customization.md` §0.1, slice 2): the app
//! resolves each editor window's selection (`pm_design::look::select`) to a
//! [`Look`] built here from the theme's own source ([`Look::from_v4`],
//! [`Look::from_compat`]) and hands it to the window (`Editor::apply_look`).
//! Windows that are not editors (the Store, Background Tasks, a new window
//! before its extensions load) draw with the look an editor applied last
//! ([`tokens`]), a copy derived from that one path.
use pm_design::{
    Accessibility, PatchError, Scheme, ThemeOverride, Tokens,
    look::{Recipes, Scoped},
};
use serde_json::Value;
use std::{cell::RefCell, sync::Arc};

/// The profile's appearance for drawn windows. None follows the desktop.
#[cfg(not(target_os = "macos"))]
pub struct ProfileScheme(pub Option<Scheme>);
#[cfg(not(target_os = "macos"))]
impl gpui::Global for ProfileScheme {}

/// Field name (`"colors.accent"`) → value, in the order the theme gave them.
pub type Patch = Vec<(String, f64)>;

/// What a window draws with: a patch per appearance, token values per panel
/// and appearance (a v1–3 theme's timeline surface) and control recipes.
/// `Default` is the built-in look.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Look {
    /// Dark, then light.
    patches: [Patch; 2],
    scoped: [Arc<Scoped>; 2],
    recipes: Arc<Recipes>,
}

thread_local! {
    /// Optional agent/runtime token patch for dark and light layered on top of a [`Look`].
    static THEME: RefCell<[Patch; 2]> = const { RefCell::new([Vec::new(), Vec::new()]) };
    /// Structured override state (mode, dark/light string tokens, custom CSS).
    static OVERRIDE: RefCell<ThemeOverride> = const { RefCell::new(ThemeOverride {
        mode: None,
        dark_tokens: std::collections::BTreeMap::new(),
        light_tokens: std::collections::BTreeMap::new(),
        custom_css: None,
    }) };
}

thread_local! {
    /// The look an editor window applied last, for windows that are not
    /// editors. Written only by [`set_app_look`].
    static APP: RefCell<Look> = RefCell::new(Look::default());
}

fn index(scheme: Scheme) -> usize {
    usize::from(scheme == Scheme::Light)
}

impl Look {
    /// A look from a patch per appearance and recipes. A patch pm-design
    /// refuses is refused here.
    pub fn new(dark: Patch, light: Patch, recipes: Arc<Recipes>) -> Result<Self, PatchError> {
        for (scheme, patch) in [(Scheme::Dark, &dark), (Scheme::Light, &light)] {
            Tokens::new(scheme, Accessibility::default())
                .apply_patch(patch.iter().map(|(k, v)| (k.as_str(), *v)))?;
        }
        Ok(Look {
            patches: [dark, light],
            scoped: Default::default(),
            recipes,
        })
    }
    /// This look with per-panel token values for dark and light.
    pub fn with_scoped(mut self, dark: Scoped, light: Scoped) -> Result<Self, PatchError> {
        for (scheme, scoped) in [(Scheme::Dark, &dark), (Scheme::Light, &light)] {
            self.patched(Tokens::editor(scheme, Accessibility::default()))
                .with_scoped(Arc::new(scoped.clone()))?;
        }
        self.scoped = [Arc::new(dark), Arc::new(light)];
        Ok(self)
    }
    /// A v4 theme as `themes.register` gave it: its `tokens` for both
    /// appearances (colours `"#rrggbb"`, the rest numbers) and its control
    /// recipes. The broker validated the recipes at registration.
    pub fn from_v4(theme: &Value) -> Result<Self, String> {
        let patch = patch(&theme["tokens"])?;
        let recipes = Recipes::parse(theme)?;
        Look::new(patch.clone(), patch, Arc::new(recipes)).map_err(|e| e.0)
    }
    /// A v1–3 theme as the compat realm translated it (`nativeTheme`): a
    /// patch for dark and, when it has one, for light (else dark's), and
    /// its timeline surface (track, gutter, accent, text, line per
    /// appearance) as the timeline panel's own values.
    pub fn from_compat(theme: &Value) -> Result<Self, String> {
        let light = if theme["light"].is_object() {
            &theme["light"]
        } else {
            &theme["dark"]
        };
        let look = Look::new(patch(&theme["dark"])?, patch(light)?, Default::default())
            .map_err(|e| e.0)?;
        let surface = |scheme: &str| -> Scoped {
            let values: Vec<(String, f64)> = [
                ("track", "colors.panel"),
                ("gutter", "colors.panel_secondary"),
                ("accent", "colors.accent"),
                ("text", "colors.text"),
                ("line", "colors.separator"),
            ]
            .into_iter()
            .filter_map(|(key, field)| {
                let c = theme["timeline"][scheme][key].as_u64().filter(|c| *c <= 0xFF_FFFF)?;
                Some((field.to_owned(), c as f64))
            })
            .collect();
            if values.is_empty() {
                Scoped::new()
            } else {
                [("timeline".to_owned(), values)].into()
            }
        };
        look.with_scoped(surface("dark"), surface("light"))
            .map_err(|e| e.0)
    }
    /// `t` with this look's patch for its scheme applied, before scoped
    /// values and recipes.
    fn patched(&self, mut t: Tokens) -> Tokens {
        let scheme = t.scheme;
        // `new` validated the patch; a failure would leave `t` untouched.
        let _ = t.apply_patch(
            self.patches[index(scheme)]
                .iter()
                .map(|(k, v)| (k.as_str(), *v)),
        );
        t
    }
    /// Tokens for `scheme` in this look: its patch, its scoped values, then
    /// its recipes (their token paints resolve against the patched values).
    pub fn tokens(&self, scheme: Scheme, accessibility: Accessibility) -> Tokens {
        self.over(Tokens::new(scheme, accessibility))
    }
    /// The same look over the editing workspace's own tokens.
    pub fn editor_tokens(&self, scheme: Scheme, accessibility: Accessibility) -> Tokens {
        self.over(Tokens::editor(scheme, accessibility))
    }
    fn over(&self, base: Tokens) -> Tokens {
        let scheme = base.scheme;
        let mut t = self.patched(base);
        let scoped = &self.scoped[index(scheme)];
        if !scoped.is_empty() {
            // `with_scoped` validated the values.
            t = t.clone().with_scoped(scoped.clone()).unwrap_or(t);
        }
        if self.recipes.is_empty() {
            t
        } else {
            t.with_recipes(self.recipes.clone())
        }
    }
}

/// A v4 theme's `tokens` as a patch: colours `"#rrggbb"`, the rest numbers.
/// Unknown tokens are refused when the patch is applied ([`Look::new`]).
pub fn patch(tokens: &Value) -> Result<Patch, String> {
    let fields = tokens.as_object().ok_or("A theme needs a tokens object.")?;
    fields
        .iter()
        .map(|(name, value)| {
            let number = match value {
                Value::Number(n) => n.as_f64(),
                Value::String(hex) => hex
                    .strip_prefix('#')
                    .filter(|h| h.len() == 6)
                    .and_then(|h| u32::from_str_radix(h, 16).ok())
                    .map(f64::from),
                _ => None,
            };
            number
                .map(|n| (name.clone(), n))
                .ok_or_else(|| format!("Theme token {name} needs a number or a #rrggbb colour."))
        })
        .collect()
}

/// Returns the active [`ThemeOverride`] for this thread.
pub fn current_override() -> ThemeOverride {
    OVERRIDE.with(|o| o.borrow().clone())
}

/// Validates a [`ThemeOverride`] without mutating thread-local state and
/// returns its resolved `[dark, light]` token patches.
pub fn validate_override(override_state: &ThemeOverride) -> Result<[Patch; 2], PatchError> {
    let dark = override_state.to_patch(Scheme::Dark)?;
    let light = override_state.to_patch(Scheme::Light)?;
    for (scheme, patch) in [(Scheme::Dark, &dark), (Scheme::Light, &light)] {
        Tokens::new(scheme, Accessibility::default())
            .apply_patch(patch.iter().map(|(k, v)| (k.as_str(), *v)))?;
    }
    Ok([dark, light])
}

/// Replaces the active [`ThemeOverride`] atomically, validating all tokens first.
pub fn set_override(override_state: ThemeOverride) -> Result<(), PatchError> {
    let patches = validate_override(&override_state)?;
    THEME.with(|t| *t.borrow_mut() = patches);
    OVERRIDE.with(|o| *o.borrow_mut() = override_state);
    Ok(())
}

/// Records the look an editor window just applied, for windows that are
/// not editors.
pub fn set_app_look(look: &Look) {
    APP.with(|a| {
        if *a.borrow() != *look {
            *a.borrow_mut() = look.clone();
        }
    });
}

/// The look an editor applied last: a new editor window starts with it.
pub fn app_look() -> Look {
    APP.with(|a| a.borrow().clone())
}

/// Applies any active runtime [`ThemeOverride`] token patch onto `tokens`.
fn apply_runtime_override(mut t: Tokens, scheme: Scheme) -> Tokens {
    THEME.with(|p| {
        let p = &p.borrow()[index(scheme)];
        if !p.is_empty() {
            let _ = t.apply_patch(p.iter().map(|(k, v)| (k.as_str(), *v)));
        }
    });
    hold_still(t)
}

/// Reduce Interface Motion turns animations off, so the short fades the
/// system's Reduce Motion leaves in place are over at once too. The side
/// panels' choice comes along the same way.
pub fn hold_still(mut t: Tokens) -> Tokens {
    t.even_side_panels = crate::native::even_side_panels();
    if crate::native::reduce_interface_motion() {
        still(&mut t.motion);
    }
    t
}
/// One millisecond, not zero: Core Animation reads zero as its default.
fn still(motion: &mut pm_design::Motion) {
    motion.reduced = 0.001;
    motion.menu_fade = 0.001;
}

/// Pure token resolution for `look` + `override_state` without reading thread-local state.
pub fn tokens_for_override(
    look: &Look,
    override_state: &ThemeOverride,
    fallback: Scheme,
    accessibility: Accessibility,
) -> Tokens {
    let scheme = override_state.effective_scheme(fallback);
    let mut t = look.editor_tokens(scheme, accessibility);
    if let Ok(patch) = override_state.to_patch(scheme)
        && !patch.is_empty()
    {
        let _ = t.apply_patch(patch.iter().map(|(k, v)| (k.as_str(), *v)));
    }
    hold_still(t)
}

/// Tokens for `look` using the active override's `mode` (`"dark"`/`"light"`),
/// falling back to `fallback` when `mode` is unset or `"system"`, with any
/// runtime token overrides layered on top.
pub fn effective_tokens_for_look(
    look: &Look,
    fallback: Scheme,
    accessibility: Accessibility,
) -> Tokens {
    let scheme = current_override().effective_scheme(fallback);
    apply_runtime_override(look.editor_tokens(scheme, accessibility), scheme)
}

/// The current tokens as the theme pipeline's `environment.nativeTokens`
/// (`{"metrics.gap": 6, …}`), so length patches are relative to native values.
pub fn native_tokens(t: &Tokens) -> serde_json::Map<String, serde_json::Value> {
    Tokens::PATCHABLE
        .iter()
        .filter_map(|name| Some((name.to_string(), t.field(name)?.into())))
        .collect()
}

/// What Home, the Store, sheets and other windows opened from an editor draw
/// with: its appearance and settings, without the editor's own tokens.
pub fn window_tokens(editor: &Tokens) -> Tokens {
    tokens(editor.scheme, editor.accessibility)
}

/// Editor tokens in the look an editor applied last.
pub fn editor_tokens(scheme: Scheme, accessibility: Accessibility) -> Tokens {
    let t = APP.with(|a| a.borrow().editor_tokens(scheme, accessibility));
    apply_runtime_override(t, scheme)
}

/// Tokens for a window that is not an editor: the look an editor applied
/// last, plus any runtime override.
pub fn tokens(scheme: Scheme, accessibility: Accessibility) -> Tokens {
    let t = APP.with(|a| a.borrow().tokens(scheme, accessibility));
    apply_runtime_override(t, scheme)
}
