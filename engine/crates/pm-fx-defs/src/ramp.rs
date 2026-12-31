//! The Gradient Ramp: its colour stops, how they blend, and the effect's
//! current revision. The shader, the panel's bar and a newly placed stop all
//! read a ramp the same way: `sample` is the shader's own arithmetic.
use crate::{
    Parameter,
    catalog::{EffectShader, MainEffects, effect_version},
    handles::{MAX_STOPS, Stop},
};
use serde_json::{Value, json};

pub const GRADIENT: &str = "gradient";
/// `rampShape`'s last choice: the layer's own brightness picks the colour,
/// so the ramp has no place in the frame.
pub const SHAPE_BRIGHTNESS: f64 = 5.;

/// How the colours between two stops are made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Blend {
    /// Even steps to the eye (Oklab): blue to yellow without a grey middle.
    #[default]
    Perceptual,
    /// The stored red, green and blue, as every ramp before revision 4.
    Rgb,
    /// Perceptual, easing in and out of every stop.
    Smooth,
    /// No blend: each stop's colour up to halfway to the next.
    Steps,
}
impl Blend {
    /// The `blend` parameter's value as the shader reads it.
    pub fn from_value(v: f64) -> Self {
        match v {
            v if v > 2.5 => Self::Steps,
            v if v > 1.5 => Self::Smooth,
            v if v > 0.5 => Self::Rgb,
            _ => Self::Perceptual,
        }
    }
}

fn oklab(c: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = c.map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    });
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}
fn from_oklab(c: [f64; 3]) -> [f64; 3] {
    let l = (c[0] + 0.3963377774 * c[1] + 0.2158037573 * c[2]).powi(3);
    let m = (c[0] - 0.1055613458 * c[1] - 0.0638541728 * c[2]).powi(3);
    let s = (c[0] - 0.0894841775 * c[1] - 1.2914855480 * c[2]).powi(3);
    [
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    ]
    .map(|v| {
        let v = v.max(0.);
        (if v <= 0.0031308 {
            v * 12.92
        } else {
            1.055 * v.powf(1. / 2.4) - 0.055
        })
        .clamp(0., 1.)
    })
}
fn mix(a: [f64; 4], b: [f64; 4], f: f64, blend: Blend) -> [f64; 4] {
    let f = match blend {
        Blend::Steps => f64::from(f >= 0.5),
        Blend::Smooth => f * f * (3. - 2. * f),
        _ => f,
    };
    if f <= 0. {
        return a;
    }
    if f >= 1. {
        return b;
    }
    let line = |a: f64, b: f64| a + (b - a) * f;
    let rgb = if blend == Blend::Rgb {
        std::array::from_fn(|i| line(a[i], b[i]))
    } else {
        let (from, to) = (oklab([a[0], a[1], a[2]]), oklab([b[0], b[1], b[2]]));
        from_oklab(std::array::from_fn(|i| line(from[i], to[i])))
    };
    [rgb[0], rgb[1], rgb[2], line(a[3], b[3])]
}
/// The stops in ramp order. Stored order is the order they were made in: a
/// stop dragged past another keeps its index.
pub fn sorted(stops: &[Stop]) -> Vec<Stop> {
    let mut out = stops.to_vec();
    out.sort_by(|a, b| a.position.total_cmp(&b.position));
    out
}
/// The ramp's colour at `t`; `stops` in ramp order (`sorted`).
pub fn sample(stops: &[Stop], t: f64, blend: Blend) -> [f64; 4] {
    let Some(first) = stops.first() else {
        return [0., 0., 0., 1.];
    };
    let mut last = first;
    for stop in &stops[1..] {
        if t <= stop.position {
            let f = ((t - last.position) / (stop.position - last.position).max(1e-8)).clamp(0., 1.);
            return mix(last.color, stop.color, f, blend);
        }
        last = stop;
    }
    last.color
}
/// Adds a stop at `position` in the colour the ramp shows there, so placing
/// one changes nothing yet. Its index, or `None` when the ramp is full.
pub fn add(stops: &mut Vec<Stop>, position: f64, blend: Blend) -> Option<usize> {
    if stops.len() >= MAX_STOPS {
        return None;
    }
    let position = position.clamp(0., 1.);
    *stops = sorted(stops);
    let color = sample(stops, position, blend);
    let at = stops.partition_point(|s| s.position < position);
    stops.insert(at, Stop { position, color });
    Some(at)
}
/// Turns the ramp round. Every stop keeps its index.
pub fn reverse(stops: &mut [Stop]) {
    for s in stops {
        s.position = 1. - s.position;
    }
}
/// Spaces the stops evenly from one end to the other, in the order they
/// stand. Every stop keeps its index.
pub fn distribute(stops: &mut [Stop]) {
    let mut order: Vec<usize> = (0..stops.len()).collect();
    order.sort_by(|a, b| stops[*a].position.total_cmp(&stops[*b].position));
    let last = stops.len().saturating_sub(1).max(1) as f64;
    for (rank, i) in order.into_iter().enumerate() {
        stops[i].position = rank as f64 / last;
    }
}
/// Ramps between two sets of stops, for keyframes. The same number of stops
/// move and change colour pair by pair; otherwise both ramps are read at
/// every stop of either. `None` when that takes more stops than a ramp has.
pub fn interpolate(a: &[Stop], b: &[Stop], amount: f64) -> Option<Vec<Stop>> {
    let (a, b) = (sorted(a), sorted(b));
    let line = |a: f64, b: f64| (a + (b - a) * amount).clamp(0., 1.);
    let between = |p: &Stop, q: &Stop| Stop {
        position: line(p.position, q.position),
        color: std::array::from_fn(|i| line(p.color[i], q.color[i])),
    };
    if a.len() == b.len() {
        return Some(a.iter().zip(&b).map(|(p, q)| between(p, q)).collect());
    }
    let mut at: Vec<f64> = a.iter().chain(&b).map(|s| s.position).collect();
    at.sort_by(f64::total_cmp);
    at.dedup();
    let read = |stops: &[Stop], position: f64| Stop {
        position,
        color: sample(stops, position, Blend::Rgb),
    };
    (2..=MAX_STOPS).contains(&at.len()).then(|| {
        at.into_iter()
            .map(|t| between(&read(&a, t), &read(&b, t)))
            .collect()
    })
}

/// `#RRGGBB` or `#RRGGBBAA` as a stop's colour.
pub fn parse_hex(text: &str) -> Option<[f64; 4]> {
    let hex = text.strip_prefix('#')?;
    if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |i: usize| {
        hex.get(i * 2..i * 2 + 2)
            .and_then(|v| u8::from_str_radix(v, 16).ok())
            .map_or(1., |v| f64::from(v) / 255.)
    };
    Some(std::array::from_fn(channel))
}
/// Ramps to start from, by name: evenly spaced unless a position is given.
pub const PRESETS: &[(&str, &[&str])] = &[
    ("Black to White", &["#000000", "#FFFFFF"]),
    ("Fade to Transparent", &["#FFFFFF", "#FFFFFF00"]),
    ("Sunset", &["#2B1055", "#B5306F", "#F76B4F", "#FFD27A"]),
    ("Ocean", &["#03045E", "#0077B6", "#00B4D8", "#CAF0F8"]),
    ("Forest", &["#0B2B26", "#2F6B4F", "#8CB369", "#F4E285"]),
    ("Gold", &["#2E1A05", "#9C6B1C", "#F7D774", "#FFF8DC"]),
    (
        "Teal and Orange",
        &["#062A33", "#1F7A8C", "#F2A65A", "#FFE8C2"],
    ),
    (
        "Heat",
        &["#000004", "#57106E", "#BC3754", "#F98E09", "#FCFFA4"],
    ),
    (
        "Viridis",
        &["#440154", "#3B528B", "#21918C", "#5EC962", "#FDE725"],
    ),
    (
        "Spectrum",
        &[
            "#FF3B30", "#FFCC00", "#34C759", "#32ADE6", "#5856D6", "#FF3B30",
        ],
    ),
];
pub fn preset(name: &str) -> Option<Vec<Stop>> {
    let (_, colors) = PRESETS.iter().find(|(n, _)| *n == name)?;
    let last = (colors.len() - 1) as f64;
    colors
        .iter()
        .enumerate()
        .map(|(i, c)| {
            Some(Stop {
                position: i as f64 / last,
                color: parse_hex(c)?,
            })
        })
        .collect()
}

const SHADER: &str = include_str!("ramp.glsl");

/// `pm_ramp(t, aa)`: the ramp's colour, `aa` a pixel's width on it (what
/// Steps softens its edges over).
fn ramp_glsl() -> String {
    let mut out =
        "vec4 pm_ramp(float t,float aa){ vec4 c=u_stopsC0; float p=u_stopsP0,w;\n".to_owned();
    for i in 1..MAX_STOPS {
        out += &format!(
            "if(u_stopsCount>{i}.5){{w=max(u_stopsP{i}-p,1e-8);if(t<=u_stopsP{i})return pm_blend(c,u_stopsC{i},clamp((t-p)/w,0.,1.),aa/w);c=u_stopsC{i};p=u_stopsP{i};}}\n"
        );
    }
    out + "return c; }\n"
}

fn choice(key: &str, label: &str, options: &[&str]) -> Parameter {
    let options: Vec<_> = options
        .iter()
        .enumerate()
        .map(|(v, label)| json!({"v": v, "label": label}))
        .collect();
    serde_json::from_value(json!({
        "k": key, "label": label, "def": 0, "min": 0, "max": options.len() - 1,
        "step": 1, "unit": "", "advanced": false, "options": options,
    }))
    .expect("a ramp choice")
}

/// Revision 4: how the colours blend, six ways to lay the ramp out (the
/// layer's brightness among them), and an offset that repeats. Revision 3
/// and older stay as they were for the files that saved them.
pub(crate) fn add_revision(main: &mut MainEffects) {
    let revision = main
        .effects
        .iter_mut()
        .find(|e| e.id == GRADIENT)
        .expect("the gradient");
    let version = effect_version(revision.metadata.get("version")).expect("its version");
    let mut history = revision.clone();
    history.metadata.insert("version".into(), version.into());
    history.metadata.remove("legacy");
    let old = revision.frag.clone();
    let (declared, _) = old
        .split_once("vec4 pm_stops(")
        .expect("revision 3's stops");
    let (blend, body) = SHADER.split_once("//RAMP\n").expect("the ramp's place");
    revision.frag = format!("{declared}{blend}{}{body}", ramp_glsl());

    let mut old_params = std::mem::take(&mut revision.params);
    let mut take = |key: &str, label: &str| {
        let i = old_params
            .iter()
            .position(|p| p.k == key)
            .expect("a revision 3 parameter");
        let mut p = old_params.remove(i);
        p.label = label.into();
        p
    };
    let offset: Parameter = serde_json::from_value(json!({
        "k": "offset", "label": "Offset", "def": 0, "min": -10000, "max": 10000,
        "step": 1, "unit": "%", "advanced": false,
    }))
    .expect("the ramp's offset");
    revision.params = vec![
        take("stops", "Colors"),
        choice("blend", "Blend", &["Perceptual", "RGB", "Smooth", "Steps"]),
        choice(
            "rampShape",
            "Shape",
            &[
                "Linear",
                "Radial",
                "Angle",
                "Reflected",
                "Diamond",
                "Layer Brightness",
            ],
        ),
        take("startX", "Start X"),
        take("startY", "Start Y"),
        take("endX", "End X"),
        take("endY", "End Y"),
        offset,
        choice("repeat", "Repeat", &["Off", "Repeat", "Mirror"]),
        take("rampScatter", "Scatter"),
        take("blendWithOriginal", "Blend With Original"),
    ];
    let placed = ["startX", "startY", "endX", "endY"];
    revision.metadata.insert(
        "ui".into(),
        json!([
            {"kind": "stops", "stops": "stops", "blend": "blend"},
            {"kind": "point", "x": "startX", "y": "startY", "label": "Start"},
            {"kind": "point", "x": "endX", "y": "endY", "label": "End"},
            {"kind": "unused", "when": "rampShape", "is": SHAPE_BRIGHTNESS, "keys": placed},
        ]),
    );
    revision
        .metadata
        .insert("version".into(), (version + 1).into());
    revision
        .metadata
        .entry("legacy")
        .or_insert_with(|| Value::Array(vec![]))
        .as_array_mut()
        .expect("a list of historical definitions")
        .push(serde_json::to_value(history).expect("a serializable definition"));
    let (id, frag) = (revision.id.clone(), revision.frag.clone());
    let assembled = &main
        .shaders
        .iter()
        .find(|s| s.id == id && s.version == version)
        .expect("revision 3's program")
        .source;
    assert_eq!(assembled.matches(&old).count(), 1, "{id}");
    let source = assembled.replacen(&old, &frag, 1);
    main.shaders.push(EffectShader {
        id,
        version: version + 1,
        source,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn stop(position: f64, hex: &str) -> Stop {
        Stop {
            position,
            color: parse_hex(hex).unwrap(),
        }
    }
    fn near(a: [f64; 4], b: [f64; 4], by: f64) {
        assert!(
            a.iter().zip(b).all(|(a, b)| (a - b).abs() < by),
            "{a:?} is not {b:?}"
        );
    }
    #[test]
    fn blends_reach_their_stops_and_perceptual_keeps_colour_in_the_middle() {
        let s = [stop(0.2, "#0000FF"), stop(0.8, "#FFFF00")];
        for blend in [Blend::Perceptual, Blend::Rgb, Blend::Smooth, Blend::Steps] {
            for (t, stop) in [(0., 0), (0.2, 0), (0.8, 1), (1., 1)] {
                near(sample(&s, t, blend), s[stop].color, 1e-9);
            }
        }
        near(sample(&s, 0.5, Blend::Rgb), [0.5, 0.5, 0.5, 1.], 1e-9);
        let [r, g, b, _] = sample(&s, 0.5, Blend::Perceptual);
        assert!(
            r.max(g).max(b) - r.min(g).min(b) > 0.15,
            "a grey middle: {r} {g} {b}"
        );
        near(sample(&s, 0.49, Blend::Steps), s[0].color, 1e-9);
        near(sample(&s, 0.51, Blend::Steps), s[1].color, 1e-9);
        // Oklab there and back.
        for c in [[0.2, 0.5, 0.9], [1., 0., 0.], [0., 0., 0.], [1., 1., 1.]] {
            let back = from_oklab(oklab(c));
            assert!(
                c.iter().zip(back).all(|(a, b)| (a - b).abs() < 1e-4),
                "{c:?} {back:?}"
            );
        }
    }
    #[test]
    fn a_placed_stop_changes_nothing_and_a_full_ramp_takes_no_more() {
        let mut s = vec![stop(1., "#FFFF00"), stop(0., "#0000FF")];
        let before = sorted(&s);
        let i = add(&mut s, 0.4, Blend::Perceptual).unwrap();
        assert_eq!((i, s.len()), (1, 3));
        near(s[i].color, sample(&before, 0.4, Blend::Perceptual), 1e-9);
        while s.len() < MAX_STOPS {
            add(&mut s, 0.5, Blend::Rgb).unwrap();
        }
        assert_eq!(add(&mut s, 0.5, Blend::Rgb), None);
        assert_eq!(s.len(), MAX_STOPS);
    }
    #[test]
    fn reverse_and_distribute_keep_every_index() {
        let mut s = vec![
            stop(0.7, "#FF0000"),
            stop(0.1, "#00FF00"),
            stop(0.2, "#0000FF"),
        ];
        distribute(&mut s);
        assert_eq!(
            s.iter().map(|s| s.position).collect::<Vec<_>>(),
            [1., 0., 0.5]
        );
        reverse(&mut s);
        assert_eq!(
            s.iter().map(|s| s.position).collect::<Vec<_>>(),
            [0., 1., 0.5]
        );
        assert_eq!(s[0].color, parse_hex("#FF0000").unwrap());
    }
    #[test]
    fn ramps_move_between_keys_with_the_same_or_another_number_of_stops() {
        let a = [stop(0., "#000000"), stop(0.5, "#FF0000")];
        let b = [stop(1., "#0000FF"), stop(0.2, "#FFFFFF")];
        let mid = interpolate(&a, &b, 0.5).unwrap();
        assert_eq!(
            mid.iter().map(|s| s.position).collect::<Vec<_>>(),
            [0.1, 0.75]
        );
        near(mid[1].color, [0.5, 0., 0.5, 1.], 1e-9);
        let c = [
            stop(0., "#000000"),
            stop(0.5, "#00FF00"),
            stop(1., "#FFFFFF"),
        ];
        let mid = interpolate(&a, &c, 0.).unwrap();
        for t in [0., 0.25, 0.5, 0.75, 1.] {
            near(sample(&mid, t, Blend::Rgb), sample(&a, t, Blend::Rgb), 1e-9);
        }
        let many = |n: usize, shift: f64| -> Vec<Stop> {
            (0..n)
                .map(|i| stop((i as f64 + shift) / 16., "#FFFFFF"))
                .collect()
        };
        assert!(interpolate(&many(10, 0.), &many(9, 0.5), 0.5).is_none());
    }
    #[test]
    fn every_preset_is_a_valid_ramp() {
        for (name, _) in PRESETS {
            let stops = preset(name).unwrap();
            crate::handles::validate_stops(&serde_json::to_value(stops).unwrap()).unwrap();
        }
        assert!(preset("No such ramp").is_none());
        assert_eq!(parse_hex("#80"), None);
        assert_eq!(parse_hex("#ff000080").unwrap()[3], 128. / 255.);
    }
}
