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
    Accessibility, PatchError, Scheme, Tokens,
    look::{Recipes, Scoped},
};
use serde_json::Value;
use std::{cell::RefCell, sync::Arc};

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
            self.base(scheme, Accessibility::default())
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
    pub fn recipes(&self) -> &Arc<Recipes> {
        &self.recipes
    }
    /// Tokens for `scheme` with the patch applied, before scoped values and
    /// recipes.
    fn base(&self, scheme: Scheme, accessibility: Accessibility) -> Tokens {
        let mut t = Tokens::new(scheme, accessibility);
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
        let mut t = self.base(scheme, accessibility);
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

/// Tokens for a window that is not an editor (or an editor before its own
/// look resolves): the look an editor applied last.
pub fn tokens(scheme: Scheme, accessibility: Accessibility) -> Tokens {
    APP.with(|a| a.borrow().tokens(scheme, accessibility))
}
