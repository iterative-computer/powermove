//! Web panel tokens, generated from the same resolved tokens as native controls.
use pm_design::{ControlMaterial, ControlStyleRegistry, ResolvedControlStyle, Tokens};
use std::fmt::Write;

/// The same source-over stack the shell paints: panel tint over window tint,
/// then the shared behind-window material. WebKit lives below GPUI's window
/// tint, so omitting that first tint would expose a different panel ground.
pub fn panel_backing(t: &Tokens) -> [f64; 4] {
    let (window, window_alpha) = t.ground();
    let window_alpha = f64::from(window_alpha);
    let panel_alpha = f64::from(t.translucency.panel);
    let alpha = panel_alpha + window_alpha * (1. - panel_alpha);
    if alpha == 0. {
        return [0.; 4];
    }
    let channel = |shift: u32| {
        let panel = f64::from((t.colors.panel >> shift) & 255) / 255.;
        let window = f64::from((window >> shift) & 255) / 255.;
        (panel * panel_alpha + window * window_alpha * (1. - panel_alpha)) / alpha
    };
    [channel(16), channel(8), channel(0), alpha]
}

pub fn stylesheet(light: &Tokens, dark: &Tokens) -> String {
    stylesheet_with_controls(light, dark, &ControlStyleRegistry::default())
}

fn fmt_px(v: f32) -> String {
    let rounded = (v * 100.0).round() / 100.0;
    if (rounded - rounded.round()).abs() < 0.005 {
        format!("{}px", rounded.round() as i32)
    } else {
        format!("{rounded}px")
    }
}

fn fmt_num(v: f32) -> String {
    let rounded = (v * 1000.0).round() / 1000.0;
    if (rounded - rounded.round()).abs() < 0.0005 {
        format!("{}", rounded.round() as i32)
    } else {
        format!("{rounded}")
    }
}

fn rgba_css(rgb: u32, alpha: f32) -> String {
    format!(
        "rgb({} {} {} / {})",
        (rgb >> 16) & 255,
        (rgb >> 8) & 255,
        rgb & 255,
        fmt_num(alpha.clamp(0.0, 1.0))
    )
}

fn emit_control_vars(css: &mut String, prefix: &str, r: &ResolvedControlStyle, t: &Tokens) {
    if !r.has_override {
        return;
    }
    write!(css, "--pm-ctl-{prefix}-radius:{};", fmt_px(r.radius)).unwrap();
    if let Some(fill) = r.fill {
        write!(css, "--pm-ctl-{prefix}-bg:#{:06x};", fill & 0x00FF_FFFF).unwrap();
    } else if matches!(r.material, ControlMaterial::Transparent) {
        write!(css, "--pm-ctl-{prefix}-bg:transparent;").unwrap();
    } else if r.material.is_glass() {
        let base = r.glass_tint.unwrap_or(t.colors.panel);
        if r.reduce_transparency {
            write!(css, "--pm-ctl-{prefix}-bg:#{:06x};", base & 0x00FF_FFFF).unwrap();
        } else {
            let alpha = r.glass_opacity.unwrap_or(match r.material {
                ControlMaterial::LiquidGlass => 0.56,
                ControlMaterial::TintedGlass => 0.68,
                _ => 0.72,
            });
            write!(css, "--pm-ctl-{prefix}-bg:{};", rgba_css(base, alpha)).unwrap();
        }
    }
    if let Some(c) = r.hover_fill {
        write!(css, "--pm-ctl-{prefix}-hover-bg:#{:06x};", c & 0x00FF_FFFF).unwrap();
    }
    if let Some(c) = r.active_fill {
        write!(css, "--pm-ctl-{prefix}-active-bg:#{:06x};", c & 0x00FF_FFFF).unwrap();
    }
    if let Some(c) = r.selected_fill {
        write!(css, "--pm-ctl-{prefix}-selected-bg:#{:06x};", c & 0x00FF_FFFF).unwrap();
    }
    if let Some(c) = r.disabled_fill {
        write!(css, "--pm-ctl-{prefix}-disabled-bg:#{:06x};", c & 0x00FF_FFFF).unwrap();
    }
    if let Some(c) = r.text_color {
        write!(css, "--pm-ctl-{prefix}-fg:#{:06x};", c & 0x00FF_FFFF).unwrap();
    }
    if let Some(c) = r.active_text_color {
        write!(css, "--pm-ctl-{prefix}-active-fg:#{:06x};", c & 0x00FF_FFFF).unwrap();
    }
    if let Some(c) = r.muted_text_color {
        write!(css, "--pm-ctl-{prefix}-muted-fg:#{:06x};", c & 0x00FF_FFFF).unwrap();
    }
    if let Some(c) = r.border_color {
        write!(css, "--pm-ctl-{prefix}-border:#{:06x};", c & 0x00FF_FFFF).unwrap();
    }
    if r.border_width > 0.0 || r.border_color.is_some() {
        write!(css, "--pm-ctl-{prefix}-border-w:{};", fmt_px(r.border_width)).unwrap();
    } else if r.material.is_flat_or_solid() {
        write!(css, "--pm-ctl-{prefix}-border-w:0px;").unwrap();
    }
    if let Some(c) = r.accent {
        write!(css, "--pm-ctl-{prefix}-accent:#{:06x};", c & 0x00FF_FFFF).unwrap();
    }
    if let Some(h) = r.height {
        write!(css, "--pm-ctl-{prefix}-h:{};", fmt_px(h)).unwrap();
    }
    if let Some(px) = r.padding_x {
        write!(css, "--pm-ctl-{prefix}-px:{};", fmt_px(px)).unwrap();
    }
    if let Some(py) = r.padding_y {
        write!(css, "--pm-ctl-{prefix}-py:{};", fmt_px(py)).unwrap();
    }
    if let Some(fs) = r.font_size {
        write!(css, "--pm-ctl-{prefix}-fs:{};", fmt_px(fs)).unwrap();
    }
    if let Some(fw) = r.font_weight {
        write!(css, "--pm-ctl-{prefix}-fw:{};", fmt_num(fw)).unwrap();
    }
    if (r.opacity - 1.0).abs() > f32::EPSILON {
        write!(css, "--pm-ctl-{prefix}-opacity:{};", fmt_num(r.opacity)).unwrap();
    }
    if r.shadow == Some(false) {
        write!(css, "--pm-ctl-{prefix}-shadow:none;").unwrap();
    }
    if r.material.is_glass() && !r.reduce_transparency {
        write!(css, "--pm-ctl-{prefix}-blur:blur(18px) saturate(160%);").unwrap();
    } else if r.reduce_transparency || r.material.is_flat_or_solid() {
        write!(css, "--pm-ctl-{prefix}-blur:none;").unwrap();
    }
}

fn emit_glass_vars(css: &mut String, r: &ResolvedControlStyle, t: &Tokens) {
    if !r.has_override {
        return;
    }
    write!(css, "--pm-glass-radius:{};", fmt_px(r.radius)).unwrap();
    if r.reduce_transparency {
        let solid = r.glass_tint.or(r.fill).unwrap_or(t.colors.panel);
        write!(css, "--pm-glass-bg:#{:06x};--pm-glass-blur:none;", solid & 0x00FF_FFFF).unwrap();
    } else if r.material.is_glass() {
        let base = r.glass_tint.or(r.fill).unwrap_or(t.colors.panel);
        let alpha = r.glass_opacity.unwrap_or(match r.material {
            ControlMaterial::LiquidGlass => 0.56,
            ControlMaterial::TintedGlass => 0.68,
            _ => 0.72,
        });
        write!(
            css,
            "--pm-glass-bg:{};--pm-glass-blur:blur(18px) saturate(160%);",
            rgba_css(base, alpha)
        )
        .unwrap();
    } else if let Some(fill) = r.fill {
        write!(css, "--pm-glass-bg:#{:06x};--pm-glass-blur:none;", fill & 0x00FF_FFFF).unwrap();
    } else {
        write!(css, "--pm-glass-blur:none;").unwrap();
    }
    if let Some(c) = r.text_color {
        write!(css, "--pm-glass-fg:#{:06x};", c & 0x00FF_FFFF).unwrap();
    }
    if let Some(c) = r.border_color {
        write!(css, "--pm-glass-border:#{:06x};", c & 0x00FF_FFFF).unwrap();
    }
    if r.border_width > 0.0 || r.border_color.is_some() {
        write!(css, "--pm-glass-border-w:{};", fmt_px(r.border_width)).unwrap();
    }
    if r.shadow == Some(false) {
        css.push_str("--pm-glass-shadow:none;");
    }
    if (r.opacity - 1.0).abs() > f32::EPSILON {
        write!(css, "--pm-glass-opacity:{};", fmt_num(r.opacity)).unwrap();
    }
}

const OPT_OUT_GUARD: &str = ":where(:not([data-pm-style=\"none\"],[data-pm-style=\"none\"] *,[data-pm-style=\"tokens-only\"],[data-pm-style=\"tokens-only\"] *))";

pub fn stylesheet_with_controls(
    light: &Tokens,
    dark: &Tokens,
    controls: &ControlStyleRegistry,
) -> String {
    let mut css = String::new();
    let has_controls = !controls.is_empty();
    for (selector, t) in [(":root", light), (":root[data-pm-scheme=dark]", dark)] {
        write!(css, "{selector}{{").unwrap();
        write!(css, "--pm-ground:#{:06x};", t.colors.panel).unwrap();
        write!(css, "--pm-ground-2:#{:06x};", t.colors.panel_secondary).unwrap();
        write!(css, "--pm-window:#{:06x};", t.colors.window).unwrap();
        write!(css, "--pm-fill:#{:06x};", t.colors.fill).unwrap();
        // A value well as the native controls draw it (`kit::well_fill` and
        // `kit::well_edge`): ink at the wash step, a hairline inside it, and
        // light along its top on a dark panel. The editor's are flat.
        write!(css, "--pm-well:{};", rgba_css(t.colors.text, t.translucency.hover)).unwrap();
        let line = rgba_css(t.colors.text, t.translucency.hover / 2.);
        let border = fmt_px(t.metrics.border);
        write!(css, "--pm-well-edge:").unwrap();
        if t.scheme == pm_design::Scheme::Dark && !t.aqua() {
            write!(css, "inset 0 {border} 0 {line},").unwrap();
        }
        write!(css, "inset 0 0 0 {border} {line};").unwrap();
        write!(css, "--pm-fill-strong:#{:06x};", t.colors.fill_strong).unwrap();
        write!(css, "--pm-hover:#{:06x};", t.colors.hover).unwrap();
        write!(css, "--pm-hairline:#{:06x};", t.colors.hairline).unwrap();
        write!(css, "--pm-separator:#{:06x};", t.colors.separator).unwrap();
        write!(css, "--pm-text:#{:06x};", t.colors.text).unwrap();
        write!(css, "--pm-text-2:#{:06x};", t.colors.secondary).unwrap();
        write!(css, "--pm-text-3:#{:06x};", t.colors.muted).unwrap();
        write!(css, "--pm-accent:#{:06x};", t.colors.accent).unwrap();
        write!(css, "--pm-accent-text:#{:06x};", t.colors.accent_text).unwrap();
        write!(css, "--pm-accent-wash:#{:06x};", t.colors.accent_wash).unwrap();
        write!(css, "--pm-selected-fill:#{:06x};", t.colors.selected_fill).unwrap();
        write!(css, "--pm-selected-text:#{:06x};", t.colors.selected_text).unwrap();
        write!(css, "--pm-focus:#{:06x};", t.colors.focus).unwrap();
        write!(css, "--pm-danger:#{:06x};", t.colors.danger).unwrap();
        write!(css, "--pm-warning:#{:06x};", t.colors.warning).unwrap();
        write!(css, "--pm-success:#{:06x};", t.colors.success).unwrap();
        write!(css, "--pm-fs-caption:{}px;", t.typography.minimum).unwrap();
        write!(css, "--pm-fs-body:{}px;", t.typography.body).unwrap();
        write!(css, "--pm-fs-title:{}px;", t.typography.title).unwrap();
        write!(css, "--pm-fs-heading:{}px;", t.typography.heading).unwrap();
        write!(css, "--pm-r-control:{}px;", t.metrics.control_radius).unwrap();
        write!(css, "--pm-r-field:{}px;", t.metrics.inner_radius).unwrap();
        write!(css, "--pm-r-check:{}px;", t.radius.xs).unwrap();
        write!(css, "--pm-r-card:{}px;", t.radius.md).unwrap();
        write!(css, "--pm-r-capsule:{}px;", t.metrics.capsule_radius).unwrap();
        write!(css, "--pm-row-h:{}px;", t.metrics.row).unwrap();
        write!(css, "--pm-field-h:{}px;", t.metrics.field).unwrap();
        write!(css, "--pm-field-row-h:{}px;", t.metrics.inspector_row).unwrap();
        write!(css, "--pm-ctl-h:{}px;", t.metrics.control).unwrap();
        write!(css, "--pm-header-h:{}px;", t.metrics.header).unwrap();
        write!(css, "--pm-thumb-min:{}px;", t.metrics.thumbnail_min).unwrap();
        write!(css, "--pm-gap:{}px;", t.metrics.gap).unwrap();
        write!(css, "--pm-inset:{}px;", t.metrics.inset).unwrap();
        write!(css, "--pm-space-hair:{}px;", t.space.hair).unwrap();
        write!(css, "--pm-space-xs:{}px;", t.space.xs).unwrap();
        write!(css, "--pm-space-sm:{}px;", t.space.sm).unwrap();
        write!(css, "--pm-space-md:{}px;", t.space.md).unwrap();
        write!(css, "--pm-space-lg:{}px;", t.space.lg).unwrap();
        write!(css, "--pm-space-xl:{}px;", t.space.xl).unwrap();
        write!(css, "--pm-weight-regular:{};", t.typography.regular_weight).unwrap();
        write!(css, "--pm-weight-medium:{};", t.typography.medium_weight).unwrap();
        write!(
            css,
            "--pm-weight-semibold:{};",
            t.typography.semibold_weight
        )
        .unwrap();
        let (_, width, offset) = t.focus_ring();
        write!(
            css,
            "--pm-focus-width:{width}px;--pm-focus-offset:{offset}px;--pm-dur:{}ms;",
            if t.accessibility.reduce_motion {
                0.
            } else {
                t.motion.interaction * 1000.
            }
        )
        .unwrap();
        write!(
            css,
            "--pm-media-badge:rgb({} {} {} / {});",
            (t.colors.media_badge >> 16) & 255,
            (t.colors.media_badge >> 8) & 255,
            t.colors.media_badge & 255,
            t.metrics.media_badge_opacity
        )
        .unwrap();
        css.push_str("--pm-font:-apple-system,system-ui;--pm-font-mono:ui-monospace,'SF Mono';--pm-ease:cubic-bezier(.22,1,.36,1);");
        css.push_str("--bg-panel:var(--pm-ground);");
        css.push_str("--bg-panel-2:var(--pm-ground-2);");
        // Legacy sunken surfaces include empty meter tracks. Use the deeper
        // window tone so they remain distinct from the native panel backing.
        css.push_str("--bg-sunken:var(--pm-window);");
        css.push_str("--bg-window:var(--pm-window);");
        css.push_str("--bg-field:var(--pm-fill);");
        css.push_str("--line:var(--pm-hairline);");
        css.push_str("--tx:var(--pm-text);");
        css.push_str("--tx-2:var(--pm-text-2);");
        // The rest of v1's names extensions style with: unset, each
        // declaration using one was dropped (no hover fill, no caption size).
        css.push_str("--tx-3:var(--pm-text-3);");
        css.push_str("--bg-hover:var(--pm-hover);");
        css.push_str("--on-accent:var(--pm-selected-text);");
        css.push_str("--danger:var(--pm-danger);");
        css.push_str("--warning:var(--pm-warning);");
        css.push_str("--fs-xs:var(--pm-fs-caption);");
        css.push_str("--fs-sm:var(--pm-fs-body);");
        css.push_str("--accent:var(--pm-accent);");
        css.push_str("--f-ui:var(--pm-font);");
        css.push_str("--f-mono:var(--pm-font-mono);");
        css.push_str("--fs-md:var(--pm-fs-body);");
        css.push_str("--r-base:var(--pm-r-control);");
        css.push_str("--row-h:var(--pm-row-h);");
        css.push_str("--ctl-h:var(--pm-ctl-h);");
        css.push_str("--dur-2:var(--pm-dur);");
        css.push_str("--ease:var(--pm-ease);");
        if has_controls {
            if t.accessibility.reduce_motion {
                css.push_str("--pm-ctl-transition:none;");
            } else {
                css.push_str("--pm-ctl-transition:background var(--pm-dur) var(--pm-ease),border-color var(--pm-dur) var(--pm-ease),color var(--pm-dur) var(--pm-ease);");
            }
            let root = controls.resolve(t, "card", "webkit", "webkit.root");
            let button = controls.resolve(t, "button", "webkit", "webkit.button");
            let input = controls.resolve(t, "input", "webkit", "webkit.input");
            let select = controls.resolve(t, "select", "webkit", "webkit.select");
            let slider = controls.resolve(t, "slider", "webkit", "webkit.slider");
            let tab = controls.resolve(t, "tab", "webkit", "webkit.tab");
            let menu = controls.resolve(t, "menu", "webkit", "webkit.menu");
            let modal = controls.resolve(t, "popover", "webkit", "webkit.modal");
            let glass_popover = controls.resolve(t, "popover", "popover", "glass.popover");
            emit_control_vars(&mut css, "root", &root, t);
            emit_control_vars(&mut css, "button", &button, t);
            emit_control_vars(&mut css, "input", &input, t);
            emit_control_vars(&mut css, "select", &select, t);
            emit_control_vars(&mut css, "slider", &slider, t);
            emit_control_vars(&mut css, "tab", &tab, t);
            emit_control_vars(&mut css, "menu", &menu, t);
            emit_control_vars(&mut css, "modal", &modal, t);
            emit_glass_vars(&mut css, &glass_popover, t);
        }
        css.push('}');
    }
    // `none` on a contribution also stops inherited host variables.
    css.push_str(":where([data-pm-style=none]){");
    let token_names: std::collections::BTreeSet<String> = css
        .split("--")
        .skip(1)
        .filter_map(|part| part.split_once(':').map(|(name, _)| name.to_owned()))
        .filter(|name| name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        .collect();
    for name in token_names {
        write!(css, "--{name}:initial;").unwrap();
    }
    css.push('}');
    css.push_str(include_str!("pm-native.css"));
    if has_controls {
        emit_controls_layer(&mut css, light, dark, controls);
    }
    css
}

fn emit_controls_layer(
    css: &mut String,
    light: &Tokens,
    dark: &Tokens,
    controls: &ControlStyleRegistry,
) {
    let any_override = |class: &str, surface: &str, id: &str| -> bool {
        controls.resolve(light, class, surface, id).has_override
            || controls.resolve(dark, class, surface, id).has_override
    };
    let g = OPT_OUT_GUARD;
    css.push_str("\n@layer pm-controls {\n");
    if any_override("card", "webkit", "webkit.root") {
        writeln!(
            css,
            "  body{g},[data-pm-contribution]{g}{{color:var(--pm-ctl-root-fg,var(--pm-text));font-size:var(--pm-ctl-root-fs,var(--pm-fs-body));opacity:var(--pm-ctl-root-opacity,1);}}"
        )
        .unwrap();
    }
    if any_override("button", "webkit", "webkit.button") {
        writeln!(
            css,
            "  button{g},.pm-button{g},.pm-icon-button{g}{{border-radius:var(--pm-ctl-button-radius,var(--pm-r-control));background:var(--pm-ctl-button-bg,var(--pm-fill));color:var(--pm-ctl-button-fg,inherit);border:var(--pm-ctl-button-border-w,0px) solid var(--pm-ctl-button-border,transparent);min-height:var(--pm-ctl-button-h,var(--pm-ctl-h));padding:var(--pm-ctl-button-py,0px) var(--pm-ctl-button-px,var(--pm-gap));opacity:var(--pm-ctl-button-opacity,1);box-shadow:var(--pm-ctl-button-shadow,none);transition:var(--pm-ctl-transition,none);}}"
        )
        .unwrap();
        writeln!(
            css,
            "  button:not(:disabled):hover{g},.pm-button:not(:disabled):hover{g}{{background:var(--pm-ctl-button-hover-bg,var(--pm-ctl-button-bg,var(--pm-hover)));}}"
        )
        .unwrap();
        writeln!(
            css,
            "  button:not(:disabled):active{g},.pm-button:not(:disabled):active{g}{{background:var(--pm-ctl-button-active-bg,var(--pm-ctl-button-selected-bg,var(--pm-fill-strong)));color:var(--pm-ctl-button-active-fg,var(--pm-ctl-button-fg,inherit));}}"
        )
        .unwrap();
        writeln!(
            css,
            "  button:is([aria-pressed=\"true\"],[aria-selected=\"true\"],.is-selected){g},.pm-button:is([aria-pressed=\"true\"],[aria-selected=\"true\"],.is-selected){g}{{background:var(--pm-ctl-button-selected-bg,var(--pm-ctl-button-active-bg,var(--pm-selected-fill)));color:var(--pm-ctl-button-active-fg,var(--pm-selected-text));}}"
        )
        .unwrap();
        writeln!(
            css,
            "  button:disabled{g},.pm-button:disabled{g}{{background:var(--pm-ctl-button-disabled-bg,var(--pm-ctl-button-bg,var(--pm-fill)));color:var(--pm-ctl-button-muted-fg,var(--pm-text-3));}}"
        )
        .unwrap();
    }
    if any_override("input", "webkit", "webkit.input") {
        writeln!(
            css,
            "  input:not([type=\"checkbox\"],[type=\"radio\"],[type=\"range\"],[type=\"color\"],[type=\"file\"]):where(:not([data-pm-style=\"none\"],[data-pm-style=\"none\"] *,[data-pm-style=\"tokens-only\"],[data-pm-style=\"tokens-only\"] *)),textarea{g},.pm-field{g}{{border-radius:var(--pm-ctl-input-radius,var(--pm-r-control));background:var(--pm-ctl-input-bg,var(--pm-fill));color:var(--pm-ctl-input-fg,inherit);border:var(--pm-ctl-input-border-w,0px) solid var(--pm-ctl-input-border,transparent);min-height:var(--pm-ctl-input-h,var(--pm-ctl-h));padding:var(--pm-ctl-input-py,0px) var(--pm-ctl-input-px,var(--pm-gap));opacity:var(--pm-ctl-input-opacity,1);box-shadow:var(--pm-ctl-input-shadow,none);transition:var(--pm-ctl-transition,none);}}"
        )
        .unwrap();
    }
    if any_override("select", "webkit", "webkit.select") {
        writeln!(
            css,
            "  select{g},.pm-select{g}{{border-radius:var(--pm-ctl-select-radius,var(--pm-r-control));background-color:var(--pm-ctl-select-bg,var(--pm-fill));color:var(--pm-ctl-select-fg,inherit);border:var(--pm-ctl-select-border-w,0px) solid var(--pm-ctl-select-border,transparent);min-height:var(--pm-ctl-select-h,var(--pm-ctl-h));padding-left:var(--pm-ctl-select-px,var(--pm-gap));opacity:var(--pm-ctl-select-opacity,1);box-shadow:var(--pm-ctl-select-shadow,none);transition:var(--pm-ctl-transition,none);}}"
        )
        .unwrap();
    }
    if any_override("slider", "webkit", "webkit.slider") {
        writeln!(
            css,
            "  input[type=\"range\"]{g}{{accent-color:var(--pm-ctl-slider-accent,var(--pm-ctl-slider-active-bg,var(--pm-accent)));border-radius:var(--pm-ctl-slider-radius,var(--pm-r-control));opacity:var(--pm-ctl-slider-opacity,1);transition:var(--pm-ctl-transition,none);}}"
        )
        .unwrap();
    }
    if any_override("tab", "webkit", "webkit.tab") {
        writeln!(
            css,
            "  [role=\"tab\"]{g},.pm-tab{g},.pm-segmented>button{g},.pm-segmented>[role=\"radio\"]{g}{{border-radius:var(--pm-ctl-tab-radius,var(--pm-r-control));background:var(--pm-ctl-tab-bg,transparent);color:var(--pm-ctl-tab-fg,inherit);border:var(--pm-ctl-tab-border-w,0px) solid var(--pm-ctl-tab-border,transparent);min-height:var(--pm-ctl-tab-h,var(--pm-ctl-h));padding:var(--pm-ctl-tab-py,0px) var(--pm-ctl-tab-px,var(--pm-gap));opacity:var(--pm-ctl-tab-opacity,1);box-shadow:var(--pm-ctl-tab-shadow,none);transition:var(--pm-ctl-transition,none);}}"
        )
        .unwrap();
        writeln!(
            css,
            "  [role=\"tab\"]:hover{g},.pm-tab:hover{g},.pm-segmented>button:hover{g}{{background:var(--pm-ctl-tab-hover-bg,var(--pm-hover));}}"
        )
        .unwrap();
        writeln!(
            css,
            "  [role=\"tab\"][aria-selected=\"true\"]{g},.pm-tab.is-selected{g},.pm-segmented>:is([aria-pressed=\"true\"],[aria-checked=\"true\"],.is-selected){g}{{background:var(--pm-ctl-tab-selected-bg,var(--pm-ctl-tab-active-bg,var(--pm-fill-strong)));color:var(--pm-ctl-tab-active-fg,var(--pm-text));}}"
        )
        .unwrap();
    }
    if any_override("menu", "webkit", "webkit.menu") {
        writeln!(
            css,
            "  [role=\"menu\"]{g},.pm-menu{g}{{border-radius:var(--pm-ctl-menu-radius,var(--pm-r-card));background:var(--pm-ctl-menu-bg,var(--pm-ground-2));color:var(--pm-ctl-menu-fg,var(--pm-text));border:var(--pm-ctl-menu-border-w,0px) solid var(--pm-ctl-menu-border,var(--pm-hairline));backdrop-filter:var(--pm-ctl-menu-blur,none);-webkit-backdrop-filter:var(--pm-ctl-menu-blur,none);box-shadow:var(--pm-ctl-menu-shadow,none);opacity:var(--pm-ctl-menu-opacity,1);transition:var(--pm-ctl-transition,none);}}"
        )
        .unwrap();
        writeln!(
            css,
            "  [role=\"menuitem\"]:hover{g},.pm-menu-item:hover{g}{{background:var(--pm-ctl-menu-hover-bg,var(--pm-hover));}}"
        )
        .unwrap();
    }
    if any_override("popover", "webkit", "webkit.modal") {
        writeln!(
            css,
            "  [data-pm-modal]{g},[role=\"dialog\"]:not([data-pm-popover]){g},.pm-modal{g}{{border-radius:var(--pm-ctl-modal-radius,var(--pm-r-card));background:var(--pm-ctl-modal-bg,var(--pm-ground));color:var(--pm-ctl-modal-fg,var(--pm-text));border:var(--pm-ctl-modal-border-w,0px) solid var(--pm-ctl-modal-border,var(--pm-hairline));backdrop-filter:var(--pm-ctl-modal-blur,none);-webkit-backdrop-filter:var(--pm-ctl-modal-blur,none);box-shadow:var(--pm-ctl-modal-shadow,none);opacity:var(--pm-ctl-modal-opacity,1);transition:var(--pm-ctl-transition,none);}}"
        )
        .unwrap();
    }
    if any_override("popover", "popover", "glass.popover") {
        writeln!(
            css,
            "  [data-pm-popover]{g},.pm-popover{g}{{border-radius:var(--pm-glass-radius,var(--pm-r-card));background:var(--pm-glass-bg,var(--pm-ground));color:var(--pm-glass-fg,var(--pm-text));border:var(--pm-glass-border-w,0px) solid var(--pm-glass-border,var(--pm-hairline));backdrop-filter:var(--pm-glass-blur,none);-webkit-backdrop-filter:var(--pm-glass-blur,none);box-shadow:var(--pm-glass-shadow,none);opacity:var(--pm-glass-opacity,1);transition:var(--pm-ctl-transition,none);}}"
        )
        .unwrap();
    }
    writeln!(
        css,
        "  @media (prefers-reduced-motion: reduce){{button{g},.pm-button{g},input{g},select{g},textarea{g},[role=\"tab\"]{g},[role=\"menu\"]{g},[data-pm-modal]{g},[data-pm-popover]{g}{{transition:none;}}}}"
    )
    .unwrap();
    css.push_str("}\n");
}

#[cfg(test)]
#[path = "native_style_tests.rs"]
mod tests;

#[cfg(test)]
mod control_style_tests {
    use super::*;
    use pm_design::{Accessibility, ControlStyle, Scheme};

    #[test]
    fn empty_controls_produces_identical_stylesheet() {
        let l = Tokens::new(Scheme::Light, Accessibility::default());
        let d = Tokens::new(Scheme::Dark, Accessibility::default());
        let reg = ControlStyleRegistry::default();
        assert_eq!(stylesheet(&l, &d), stylesheet_with_controls(&l, &d, &reg));
    }

    #[test]
    fn controls_emit_scoped_vars_glass_and_accessibility_fallbacks() {
        let mut reg = ControlStyleRegistry::default();
        reg.apply_preset("after-effects").unwrap();
        reg.set(
            "glass.popover",
            ControlStyle {
                material: Some(ControlMaterial::LiquidGlass),
                glass_tint: Some(0x112233),
                glass_opacity: Some(0.5),
                ..ControlStyle::default()
            },
        )
        .unwrap();

        let l = Tokens::new(Scheme::Light, Accessibility::default());
        let d = Tokens::new(Scheme::Dark, Accessibility::default());
        let css = stylesheet_with_controls(&l, &d, &reg);
        assert!(css.contains("--pm-ctl-button-radius:2px;"));
        assert!(css.contains("--pm-ctl-button-bg:#232323;"));
        assert!(css.contains("--pm-glass-blur:blur(18px) saturate(160%);"));
        assert!(css.contains("@layer pm-controls"));
        assert!(css.contains("--pm-ctl-button-radius:initial;"));
        assert!(css.contains("--pm-glass-blur:initial;"));

        let reduced = Tokens::new(
            Scheme::Dark,
            Accessibility {
                reduce_transparency: true,
                reduce_motion: true,
                ..Accessibility::default()
            },
        );
        let reduced_css = stylesheet_with_controls(&reduced, &reduced, &reg);
        assert!(reduced_css.contains("--pm-glass-blur:none;"));
        assert!(reduced_css.contains("--pm-glass-bg:#112233;"));
        assert!(reduced_css.contains("--pm-ctl-transition:none;"));
    }
}
