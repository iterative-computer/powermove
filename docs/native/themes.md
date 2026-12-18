# v1–3 themes in the native app

A v1–3 extension can register a theme: design tokens plus CSS written for the
old app. `apps/native/js/themes` turns one into values the native shell can use.
It is plain ECMAScript with no browser, Node, network or disk access, bundled
into the trusted compat realm.

## The path

1. `js/compat/src/native-theme.ts` runs `translateTheme` and `evaluateTheme`
   over the active theme once per scheme, so the window can follow its
   appearance without asking the realm again.
2. The result carries a patch of `pm-design` token fields for dark and light,
   the timeline's colours (track, gutter, accent, text, line) and a list of
   blockers: parts of the theme the native shell cannot show.
3. `apply_v1_theme` in `app/src/extensions.rs` applies the patch through
   `pm_shell::theme::Look::from_compat`. A theme that fails to apply is
   reported and leaves the current look alone.

Web panels get `compat-host/src/pm-native.css` instead. Author rules override
its base cascade layer.

Surface rules beyond tokens and the timeline colours are evaluated but not
applied natively.

## `translateTheme(definition, options)`

Takes the shipped `{id, name, scheme, tokens, darkTokens, css, rootAttributes}`
shape and returns a serializable program. Malformed CSS throws a `ThemeError`.

- The 82 tokens of the v1.2.0 foundation are included by default.
- Inline token values beat normal declarations, `!important` beats inline
  values, and workspace tokens apply last.
- `rootAttributes.style` replaces the inline dictionary, as `setAttribute` did.
- A Store theme is limited to custom properties on `root`, `html` and `body`,
  and its root attributes are removed.
- Unknown properties, pseudos, conditions and at-rules are kept with their
  source and reported, never dropped silently.

## `evaluateTheme(program, tree, environment)`

Takes a tree of `{id, cssId?, tag, classes?, attributes?, states?, children?}`
and the viewport, scheme and accessibility preferences. It resolves selectors,
media and container conditions, the cascade and custom properties, and returns
the token patch, per-surface styles, painter inputs and blockers.

Custom properties are case-sensitive and compute where they are declared.
Cycles, including those inside fallbacks, are invalid at computed-value time.

## Tokens

`FOUNDATION_TOKENS` in `tokens.mjs` maps every foundation token. 27 of the 82
have a `pm-design` field; `crates/design/tests/spec.rs` checks each destination
against `Tokens::PATCHABLE`. The rest keep a typed `legacy.<kind>.<name>` value.

A value equal to the v1.2.0 default is not projected, because it is the old
app's look and not the author's choice. Translucent colours composite over the
panel, and lengths move relative to the native value.

## Tests

```sh
node --test apps/native/js/themes/test/*.test.mjs
node apps/native/js/themes/scripts/catalog.mjs --check
```

The catalog check reads the `v1.2.0` sources from Git and proves the translator
still covers every selector in [the v1 inventory](t1-themes.md).
