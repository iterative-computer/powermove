//! CSS colors as a canvas `fillStyle` or `strokeStyle` setter parses them.
//!
//! Parsed here: hex, `rgb()`/`rgba()`, `hsl()`/`hsla()`, `hwb()`, every CSS
//! named color and `transparent`. Decimal functional channels stay float;
//! hex and named colors retain their byte-exact values. CSS Color 4/5 (`lab()`, `lch()`, `oklab()`, `oklch()`,
//! `color()`, `color-mix()`, relative colors, `calc()`, `currentcolor`, and
//! the system colors a detached canvas resolves) come from
//! [`super::color4`], Blink's color model, as unclamped sRGB. A string the
//! setter rejects keeps the context's previous style; callers pass that
//! fallback ([`Rejected::Invalid`]). Valid CSS colors neither module
//! reproduces (system colors not measured) are [`Rejected::Unsupported`]:
//! the renderer refuses such a layer rather than drawing the fallback. Any
//! functional notation that fails to parse counts as unsupported, so a
//! string is only ever drawn as the fallback when it is certainly not a
//! color.
//!
//! Values are E-encoded straight RGBA in 0..1. The paint pass decodes
//! them when the project uses LinearLight compositing.

use pm_color::css::named;

/// Straight (unpremultiplied) RGBA, E-encoded, 0..1.
pub type Rgba = [f64; 4];

pub const BLACK: Rgba = [0.0, 0.0, 0.0, 1.0];
pub const WHITE: Rgba = [1.0, 1.0, 1.0, 1.0];

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn hex(s: &str) -> Option<Rgba> {
    let b = s.as_bytes();
    let d: Option<Vec<u8>> = b.iter().map(|c| hex_digit(*c)).collect();
    let d = d?;
    let byte = |hi: u8, lo: u8| f64::from(hi * 16 + lo) / 255.0;
    match d.len() {
        3 => Some([byte(d[0], d[0]), byte(d[1], d[1]), byte(d[2], d[2]), 1.0]),
        4 => Some([
            byte(d[0], d[0]),
            byte(d[1], d[1]),
            byte(d[2], d[2]),
            byte(d[3], d[3]),
        ]),
        6 => Some([byte(d[0], d[1]), byte(d[2], d[3]), byte(d[4], d[5]), 1.0]),
        8 => Some([
            byte(d[0], d[1]),
            byte(d[2], d[3]),
            byte(d[4], d[5]),
            byte(d[6], d[7]),
        ]),
        _ => None,
    }
}

/// A CSS `<number>` token: an optional sign, digits with an optional
/// fraction (or a fraction alone), and an optional exponent. Rust's float
/// parser also takes `5.`, `inf`, `infinity` and `NaN`, none of which is a
/// CSS number, so the token is checked before it is parsed. A value that
/// overflows to infinity is refused too.
fn css_number(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let mut i = 0;
    if matches!(b.first(), Some(b'+' | b'-')) {
        i += 1;
    }
    let digits = |i: &mut usize| {
        let start = *i;
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i - start
    };
    let int = digits(&mut i);
    let frac = if b.get(i) == Some(&b'.') {
        i += 1;
        let n = digits(&mut i);
        if n == 0 {
            return None;
        }
        n
    } else {
        0
    };
    if int == 0 && frac == 0 {
        return None;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        if digits(&mut i) == 0 {
            return None;
        }
    }
    if i != b.len() {
        return None;
    }
    let v: f64 = s.parse().ok()?;
    v.is_finite().then_some(v)
}

/// One `rgb()`/`rgba()` component: a number (0..255) or a percentage.
fn channel(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        return Some((css_number(p)? / 100.0).clamp(0.0, 1.0));
    }
    Some(css_number(s)?.clamp(0.0, 255.0) / 255.0)
}

fn alpha(s: &str) -> Option<f64> {
    let s = s.trim();
    if let Some(p) = s.strip_suffix('%') {
        return Some((css_number(p)? / 100.0).clamp(0.0, 1.0));
    }
    Some(css_number(s)?.clamp(0.0, 1.0))
}

/// `rgb()`/`rgba()` arguments.
fn functional(args: &str) -> Option<Rgba> {
    let ([r, g, b], a) = components(args)?;
    // The legacy syntax takes three numbers or three percentages; the
    // modern one may mix them. Mixed channels are not reproduced either way.
    let percents = [r, g, b].iter().filter(|c| c.ends_with('%')).count();
    if percents != 0 && percents != 3 {
        return None;
    }
    Some([
        channel(r)?,
        channel(g)?,
        channel(b)?,
        match a {
            Some(a) => alpha(a)?,
            None => 1.0,
        },
    ])
}

/// The arguments of a functional notation: three components and an
/// optional alpha, in the legacy comma syntax or the space syntax with
/// `/ alpha`.
fn components(args: &str) -> Option<([&str; 3], Option<&str>)> {
    let (main, slash_alpha) = match args.split_once('/') {
        Some((m, a)) => (m, Some(a)),
        None => (args, None),
    };
    let comma = main.contains(',');
    let parts: Vec<&str> = if comma {
        main.split(',').map(str::trim).collect()
    } else {
        main.split_whitespace().collect()
    };
    if comma && slash_alpha.is_some() {
        return None;
    }
    let slash_alpha = slash_alpha.map(str::trim);
    // Every component is one token (`50 %` is not a percentage), and the
    // legacy comma syntax has no `none`.
    let bad = |p: &&str| {
        p.is_empty() || p.contains(char::is_whitespace) || (comma && p.eq_ignore_ascii_case("none"))
    };
    if parts.iter().any(bad) || slash_alpha.iter().any(bad) {
        return None;
    }
    match (parts.len(), slash_alpha) {
        (3, a) => Some(([parts[0], parts[1], parts[2]], a)),
        (4, None) if comma => Some(([parts[0], parts[1], parts[2]], Some(parts[3]))),
        _ => None,
    }
}

/// A hue in degrees: a number, or an angle in `deg`, `rad`, `grad`, `turn`.
fn hue(s: &str) -> Option<f64> {
    let s = s.trim();
    if s.eq_ignore_ascii_case("none") {
        return Some(0.0);
    }
    let lower = s.to_ascii_lowercase();
    let (num, factor) = if let Some(v) = lower.strip_suffix("grad") {
        (v, 360.0 / 400.0)
    } else if let Some(v) = lower.strip_suffix("deg") {
        (v, 1.0)
    } else if let Some(v) = lower.strip_suffix("rad") {
        (v, 180.0 / std::f64::consts::PI)
    } else if let Some(v) = lower.strip_suffix("turn") {
        (v, 360.0)
    } else {
        (lower.as_str(), 1.0)
    };
    Some((css_number(num)? * factor).rem_euclid(360.0))
}

/// An `hsl()`/`hwb()` percentage component as 0..1: a percentage, or in
/// the space syntax a number on the 0..100 scale (CSS Color 4).
fn percent(s: &str, number_ok: bool) -> Option<f64> {
    let s = s.trim();
    if number_ok && s.eq_ignore_ascii_case("none") {
        return Some(0.0);
    }
    let (num, ok) = match s.strip_suffix('%') {
        Some(p) => (p, true),
        None => (s, number_ok),
    };
    if !ok {
        return None;
    }
    Some((css_number(num)? / 100.0).clamp(0.0, 1.0))
}

/// HSL to sRGB (CSS Color 4 `hslToRgb`), unrounded.
fn hsl_rgb(h: f64, s: f64, l: f64) -> [f64; 3] {
    let f = |n: f64| {
        let k = (n + h / 30.0).rem_euclid(12.0);
        let a = s * l.min(1.0 - l);
        l - a * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    [f(0.0), f(8.0), f(4.0)]
}

fn hsl(args: &str) -> Option<Rgba> {
    let ([h, s, l], a) = components(args)?;
    let numbers = !args.contains(',');
    let rgb = hsl_rgb(hue(h)?, percent(s, numbers)?, percent(l, numbers)?);
    let a = match a {
        Some(a) => alpha(a)?,
        None => 1.0,
    };
    Some([
        rgb[0].clamp(0.0, 1.0),
        rgb[1].clamp(0.0, 1.0),
        rgb[2].clamp(0.0, 1.0),
        a,
    ])
}

fn hwb(args: &str) -> Option<Rgba> {
    // `hwb()` has only the space syntax.
    if args.contains(',') {
        return None;
    }
    let ([h, w, b], a) = components(args)?;
    let (h, mut w, mut b) = (hue(h)?, percent(w, true)?, percent(b, true)?);
    if w + b >= 1.0 {
        let sum = w + b;
        w /= sum;
        b /= sum;
    }
    let base = hsl_rgb(h, 1.0, 0.5);
    let ch = |c: f64| (c * (1.0 - w - b) + w).clamp(0.0, 1.0);
    let a = match a {
        Some(a) => alpha(a)?,
        None => 1.0,
    };
    Some([ch(base[0]), ch(base[1]), ch(base[2]), a])
}

/// Why a canvas style setter does not take a string as a color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// Not a CSS color: the setter keeps its previous style.
    Invalid,
    /// A CSS color (or possibly one) this parser does not reproduce: the
    /// layer must be refused, not drawn with the previous style.
    Unsupported,
}

/// CSS system colors and `currentcolor`: valid, but resolved by the
/// document, not by this parser.
const DOCUMENT_COLORS: &[&str] = &[
    "accentcolor",
    "accentcolortext",
    "activeborder",
    "activecaption",
    "activetext",
    "appworkspace",
    "background",
    "buttonborder",
    "buttonface",
    "buttonhighlight",
    "buttonshadow",
    "buttontext",
    "canvas",
    "canvastext",
    "captiontext",
    "currentcolor",
    "field",
    "fieldtext",
    "graytext",
    "highlight",
    "highlighttext",
    "inactiveborder",
    "inactivecaption",
    "inactivecaptiontext",
    "infobackground",
    "infotext",
    "linktext",
    "mark",
    "marktext",
    "menu",
    "menutext",
    "scrollbar",
    "selecteditem",
    "selecteditemtext",
    "threeddarkshadow",
    "threedface",
    "threedhighlight",
    "threedlightshadow",
    "threedshadow",
    "visitedtext",
    "window",
    "windowframe",
    "windowtext",
];

/// Classifies a string as the canvas setter would see it: the color, or
/// why it is not drawn as one.
pub fn classify(value: &str) -> Result<Rgba, Rejected> {
    let s = value.trim();
    if let Some(h) = s.strip_prefix('#') {
        return hex(h).ok_or(Rejected::Invalid);
    }
    let lower = s.to_ascii_lowercase();
    // Blink rejects light-dark() on the detached normal-scheme canvases
    // used by the rasterizer; the setter keeps the restored paint.
    if lower.starts_with("light-dark(") {
        return Err(Rejected::Invalid);
    }

    if let Some((name, rest)) = lower.split_once('(') {
        let name = name.trim_end();
        let parsed = rest.trim_end().strip_suffix(')').and_then(|inner| {
            // Nested functions (`calc()`, relative colors) are not parsed.
            if inner.contains('(') || inner.contains(" from ") || inner.starts_with("from ") {
                return None;
            }
            match name {
                "rgb" | "rgba" => functional(inner),
                "hsl" | "hsla" => hsl(inner),
                "hwb" => hwb(inner),
                _ => None,
            }
        });
        // CSS Color 4/5 (`lab()`, `color()`, `color-mix()`, relative
        // colors, `calc()`): Blink's color model (`color4`). A functional
        // notation neither parses is refused rather than guessed.
        return parsed
            .or_else(|| super::color4::parse(s))
            .ok_or(Rejected::Unsupported);
    }
    if lower == "transparent" {
        return Ok([0.0, 0.0, 0.0, 0.0]);
    }
    if let Some([r, g, b]) = named(&lower) {
        return Ok([
            f64::from(r) / 255.0,
            f64::from(g) / 255.0,
            f64::from(b) / 255.0,
            1.0,
        ]);
    }
    // `currentcolor` and the system colors a detached canvas resolves
    // (measured); `AccentColor` is not a color to Chromium's canvas.
    if matches!(lower.as_str(), "accentcolor" | "accentcolortext") {
        return Err(Rejected::Invalid);
    }
    if lower == "highlight" {
        return Ok([128.0 / 255.0, 188.0 / 255.0, 254.0 / 255.0, 0.6]);
    }
    if let Some(c) = super::color4::parse(&lower) {
        return Ok(c);
    }
    if DOCUMENT_COLORS.contains(&lower.as_str()) {
        return Err(Rejected::Unsupported);
    }
    Err(Rejected::Invalid)
}

/// A hex color (`#` dropped), as `color4` reads one inside a function.
pub(super) fn hex_rgba(h: &str) -> Option<Rgba> {
    hex(h)
}

/// A named color or `transparent`, as `color4` reads one inside a function.
pub(super) fn named_rgba(name: &str) -> Option<Rgba> {
    if name == "transparent" {
        return Some([0.0, 0.0, 0.0, 0.0]);
    }
    named(name).map(|[r, g, b]| {
        [
            f64::from(r) / 255.0,
            f64::from(g) / 255.0,
            f64::from(b) / 255.0,
            1.0,
        ]
    })
}

/// Parses a CSS color as the canvas setter does, or `None` (the setter
/// keeps its previous value, or the color is not reproduced; see
/// [`classify`]).
pub fn parse(value: &str) -> Option<Rgba> {
    classify(value).ok()
}

/// Parses `value`, keeping `previous` when the setter would reject it.
pub fn parse_or(value: &str, previous: Rgba) -> Rgba {
    parse(value).unwrap_or(previous)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_what_documents_hold() {
        assert_eq!(parse("#fff"), Some(WHITE));
        assert_eq!(parse("#FF000080"), Some([1.0, 0.0, 0.0, 128.0 / 255.0]));
        assert_eq!(parse("rgba(255,0,0,0.5)"), Some([1.0, 0.0, 0.0, 0.5]));
        assert_eq!(
            parse(" rgb(0, 128, 255) "),
            Some([0.0, 128.0 / 255.0, 1.0, 1.0])
        );
        assert_eq!(parse("rgb(0 0 0 / 25%)"), Some([0.0, 0.0, 0.0, 0.25]));
        assert_eq!(parse("Red"), Some([1.0, 0.0, 0.0, 1.0]));
        assert_eq!(parse("transparent"), Some([0.0; 4]));
        assert_eq!(parse("#12"), None);
        assert_eq!(parse("nonsense"), None);
        assert_eq!(parse_or("nonsense", BLACK), BLACK);
    }

    fn rgb8(r: u8, g: u8, b: u8, a: f64) -> Rgba {
        [
            f64::from(r) / 255.0,
            f64::from(g) / 255.0,
            f64::from(b) / 255.0,
            a,
        ]
    }

    #[test]
    fn functional_colors_keep_fractional_channels() {
        let c = parse("rgb(10.5 20.25 30.75 / 0.6)").unwrap();
        assert_eq!(c, [10.5 / 255.0, 20.25 / 255.0, 30.75 / 255.0, 0.6]);
        assert_eq!(
            parse("rgb(12.5%, 25%, 37.5%)"),
            Some([0.125, 0.25, 0.375, 1.0])
        );
        let hsl = parse("hsl(120deg 100% 25%)").unwrap();
        assert!((hsl[1] - 0.5).abs() < 1e-12);
        assert_ne!(hsl[1], 128.0 / 255.0);
        let hwb = parse("hwb(120 20% 30%)").unwrap();
        assert!((hwb[1] - 0.7).abs() < 1e-12);
        assert_eq!(
            parse("#808080"),
            Some([128.0 / 255.0, 128.0 / 255.0, 128.0 / 255.0, 1.0])
        );
        assert_eq!(classify("hsl(0, 100, 50)"), Err(Rejected::Unsupported));
    }

    #[test]
    fn strings_outside_the_grammar_are_refused_not_guessed() {
        // Each of these is either invalid CSS or a form whose handling the
        // parser does not reproduce; none may draw as a parsed color.
        for s in [
            "hsl(none, 100%, 50%)",
            "rgb(none, 0, 0)",
            "rgb(255, 50%, 0)",
            "rgb(50 % 0% 0%)",
            "hsl(0 100 % 50%)",
            "rgb(0 0 0 / inf)",
            "rgb(0 0 0 / NaN)",
            "rgb(0, 0, 0, infinity)",
            "rgb(0 0 0 / NaN%)",
            "rgb(0 0 0 / inf%)",
            "rgb(0 0 0 / infinity%)",
            "hsl(0 100% 50% / NaN%)",
            "hwb(0 0% 0% / inf%)",
            "hsl(infdeg 100% 50%)",
            "hsl(0 NaN% 50%)",
            "rgb(NaN%, 0%, 0%)",
            "rgb(5., 0, 0)",
            "rgb(0 0 0 / 1.)",
            "rgb(1e, 0, 0)",
            "rgb(1e+, 0, 0)",
            "rgb(., 0, 0)",
            "rgb(+-1, 0, 0)",
            "rgb(0x10, 0, 0)",
            "rgb(1e999, 0, 0)",
            "hsl(.deg 100% 50%)",
            "rgb(1,,2,3)",
            "rgb(1 2 3 /)",
        ] {
            assert_eq!(classify(s), Err(Rejected::Unsupported), "{s}");
        }
        // The modern syntax may mix numbers and percentages (Blink's
        // color model, `color4`).
        assert_eq!(parse("rgb(255 50% 0)"), Some([1.0, 0.5, 0.0, 1.0]));
        assert_eq!(parse("rgb(100%, 0%, 50%)"), Some([1.0, 0.0, 0.5, 1.0]));
        assert_eq!(parse("rgb( 1 , 2 , 3 , .5 )"), Some(rgb8(1, 2, 3, 0.5)));
        // Every spelling of a CSS number still parses.
        assert_eq!(parse("rgb(+1, 2e0, 3E+0, 5e-1)"), Some(rgb8(1, 2, 3, 0.5)));
        assert_eq!(parse("rgb(-5 0 0 / -.5)"), Some(rgb8(0, 0, 0, 0.0)));
        assert_eq!(parse("rgb(0 0 0 / 2.5e1%)"), Some(rgb8(0, 0, 0, 0.25)));
        assert_eq!(parse("hsl(1.2e2deg 1e2% 25%)"), Some([0.0, 0.5, 0.0, 1.0]));
    }

    #[test]
    fn refuses_colors_it_does_not_reproduce() {
        // CSS Color 4/5 colors parse (`color4`).
        for s in [
            "oklch(70% 0.1 200)",
            "oklab(0.5 0.1 0.1)",
            "lab(50% 40 59.5)",
            "lch(52% 72 50)",
            "color(display-p3 1 0 0)",
            "color-mix(in srgb, red, blue)",
            "rgb(from red r g b)",
            "rgb(calc(255) 0 0)",
            "rgb(255 none 0)",
            "currentcolor",
            "CanvasText",
        ] {
            assert!(classify(s).is_ok(), "{s}");
        }
        assert_eq!(classify("light-dark(red, blue)"), Err(Rejected::Invalid));
        for s in ["ButtonFace", "Highlight"] {
            assert!(classify(s).is_ok(), "{s}");
        }
        // Not colors to Chromium's canvas.
        assert_eq!(classify("AccentColor"), Err(Rejected::Invalid));
        for s in ["", "nonsense", "undefined", "null", "#12", "#ggg", "5"] {
            assert_eq!(classify(s), Err(Rejected::Invalid), "{s:?}");
        }
    }

    #[test]
    fn named_colors_are_sorted_for_the_search() {
        assert_eq!(
            parse("yellowgreen"),
            Some([154.0 / 255.0, 205.0 / 255.0, 50.0 / 255.0, 1.0])
        );
        assert_eq!(parse("aliceblue").map(|c| c[0]), Some(240.0 / 255.0));
        assert_eq!(parse("rebeccapurple").map(|c| c[2]), Some(153.0 / 255.0));
    }
}
