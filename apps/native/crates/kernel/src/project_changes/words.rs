//! What was done to a layer, a composition or a file, as an editor says it:
//! `moved down`, `2 s shorter`, `6 dB quieter`. Never what the project calls
//! it and two raw numbers; a number stands where it is the point.
use super::{Kind, Part, Sides, constant, counted, said};
use crate::commands::values::channel_key;
use pm_model::{PathPart, Value, merge};

/// `Title moved 3 s later`, `Title: new text`, `Title: 6 dB quieter and Glow added`.
pub(super) fn line(name: &str, done: &[String]) -> String {
    const VERBS: [&str; 25] = [
        "blends", "changed", "fades", "flipped", "follows", "hidden", "keeps", "locked", "moved", "muted", "no", "now", "panned", "plays",
        "redrawn", "renamed", "replaced", "reversed", "rotated", "shown", "silent", "skewed", "slipped", "soloed", "unlocked",
    ];
    match done {
        [] => format!("{name} changed"),
        [one] if one.split(' ').next().is_some_and(|first| VERBS.contains(&first)) => format!("{name} {one}"),
        all => format!("{name}: {}", super::list(all)),
    }
}

/// `1.2 s`, or in frames what is shorter than a second.
fn long(by: f64, fps: f64) -> String {
    match by.abs() {
        by if by < 1. => counted((by * fps).round().max(1.) as usize, "frame"),
        by if by < 60. => format!("{} s", (by * 10.).round() / 10.),
        by => format!("{}:{:02}", (by / 60.) as u64, (by % 60.) as u64),
    }
}
/// `2 s longer`.
pub(super) fn longer(by: f64, fps: f64) -> Option<String> {
    (by.abs() * fps > 0.5).then(|| format!("{} {}", long(by, fps), if by > 0. { "longer" } else { "shorter" }))
}
/// `moved 3 s later`, `1.2 s shorter`: how a layer runs now that it ran
/// otherwise before.
pub(super) fn retimed(spans: &[[f64; 2]], fps: f64) -> Vec<String> {
    let &[was, is] = spans else { return vec![] };
    let differs = |by: f64| by.abs() * fps > 0.5;
    let (start, end) = (is[0] - was[0], is[1] - was[1]);
    let mut out = vec![];
    // With one end where it was it is only longer or shorter.
    if differs(start) && differs(end) {
        out.push(format!("moved {} {}", long(start, fps), if start > 0. { "later" } else { "earlier" }));
    }
    out.extend(longer(end - start, fps));
    out
}
/// `6 dB quieter`: how loud a sound plays, while nothing animates it.
fn louder([was, is]: [f64; 2]) -> Option<String> {
    if was == is || was < 0. || is < 0. {
        return None;
    }
    if is == 0. {
        return Some("silent".into());
    }
    if was == 0. {
        return Some("no longer silent".into());
    }
    let by = 20. * (is / was).log10();
    let much = if by.abs() < 10. { (by.abs() * 10.).round() / 10. } else { by.abs().round() };
    Some(format!("{} dB {}", much.max(0.1), if by > 0. { "louder" } else { "quieter" }))
}

/// How a property holds what it holds.
#[derive(Clone, Copy, PartialEq)]
enum Held {
    Still,
    Keys,
    Expression,
}
fn held(value: Option<&Value>) -> Held {
    let Some(value) = value.filter(|value| matches!(value, Value::Object(_))) else { return Held::Still };
    if value.get("expr").and_then(Value::as_str).is_some_and(|text| !text.is_empty()) {
        Held::Expression
    } else if value.get("kf").and_then(Value::as_array).is_some_and(|keys| !keys.is_empty()) {
        Held::Keys
    } else {
        Held::Still
    }
}
/// `position animated`, where that is what changed about it.
fn animated(what: &str, [was, is]: Sides<'_>) -> Option<String> {
    Some(match (held(was), held(is)) {
        (Held::Still, Held::Still) => return None,
        (Held::Still, Held::Keys) => format!("{what} animated"),
        (Held::Keys, Held::Keys) => format!("{what} animation changed"),
        (Held::Expression, Held::Expression) => format!("{what} expression changed"),
        (_, Held::Expression) => format!("{what} follows an expression"),
        (Held::Expression, Held::Keys) => format!("{what} animated"),
        (_, Held::Still) => format!("{what} no longer animated"),
    })
}
/// `Corner Radius` within a sentence; `3D` stays.
fn small(label: &str) -> String {
    let word = |word: &str| if word.chars().skip(1).any(char::is_uppercase) { word.to_owned() } else { word.to_lowercase() };
    label.split(' ').map(word).collect::<Vec<_>>().join(" ")
}
fn is_on(value: Option<&Value>) -> bool {
    value.map(constant).is_some_and(Value::is_truthy)
}

/// The two versions of one file whose changes are said.
pub(super) struct Told<'a> {
    pub files: [&'a Value; 2],
    pub layer: Option<&'a str>,
    pub fps: f64,
}
impl Told<'_> {
    fn at(&self, path: &[&str]) -> Sides<'_> {
        let path: Vec<PathPart> = path.iter().map(|part| PathPart::from(*part)).collect();
        self.files.map(|file| merge::value_at(file, &path))
    }
    /// The still numbers a property held and holds.
    fn numbers(&self, path: &[&str]) -> Option<[f64; 2]> {
        let [was, is] = self.at(path).map(|value| value.map(constant).and_then(Value::as_f64));
        Some([was?, is?])
    }
    /// `up` for a number that grew, `down` for one that shrank.
    fn either(&self, path: &[&str], up: &str, down: &str) -> Option<String> {
        let [was, is] = self.numbers(path)?;
        (was != is).then(|| if is > was { up } else { down }.to_owned())
    }
    /// The first of `keys` below `under` that is or was animated.
    fn moving(&self, what: &str, under: &[&str], keys: &[&str]) -> Option<String> {
        let sides = |key: &&str| self.at(&[under, &[*key]].concat());
        keys.iter().map(sides).filter(|[was, is]| was != is).find_map(|sides| animated(what, sides))
    }
    /// What was done, by the `path` that differs and what the app says of it;
    /// `None` for what is said another way.
    pub fn did(&self, path: &[String], part: &Part) -> Option<String> {
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        let on = |on: &str, off: &str| Some(if is_on(self.at(&path)[1]) { on } else { off }.to_owned());
        let name = |side: usize| part.values.as_ref().map(|values| values[side].as_str()).filter(|name| *name != "None");
        let known = match path[..] {
            ["value", "p", key] => self.transform(key),
            ["value", "d", key] => self.content(key, name(1)),
            ["value", list @ ("fx" | "audioFx"), id, ref more @ ..] => {
                let effect = part.name.split(": ").next().unwrap_or(&part.name);
                return Some(match (more, part.kind) {
                    ([], Kind::Added) => format!("{effect} added"),
                    ([], Kind::Removed) => format!("{effect} removed"),
                    (["on"], _) => format!("{effect} {}", if is_on(self.at(&path)[1]) { "on" } else { "off" }),
                    (["p", _], _) if self.alone(list, id) => self.dial(effect, &path, part),
                    _ => format!("{effect} adjusted"),
                });
            }
            ["value", "masks", _] if part.kind != Kind::Changed => {
                Some(format!("mask {}", if part.kind == Kind::Added { "added" } else { "removed" }))
            }
            ["value", "masks", ..] => Some("mask changed".into()),
            ["value", key @ ("on" | "visible")] => self.at(&["value", key])[1].is_some().then(|| on("shown", "hidden")).flatten(),
            ["value", "locked"] => on("locked", "unlocked"),
            ["value", "solo"] => on("soloed", "no longer soloed"),
            ["value", "threeD"] => on("now 3D", "no longer 3D"),
            ["value", "mblur" | "motionBlur"] => on("motion blur on", "motion blur off"),
            ["value", "parent"] => Some(name(1).map_or_else(|| "follows no other layer".into(), |other| format!("follows {other}"))),
            ["value", "matteSource"] => Some(name(1).map_or_else(|| "no matte".into(), |other| format!("cut out by {other}"))),
            ["value", "group"] => Some(name(1).map_or_else(|| "out of its group".into(), |other| format!("in {other}"))),
            ["value", "blend"] => Some(match name(1) {
                None | Some("Normal" | "Source Over") => "blends normally".into(),
                Some(mode) => format!("blends with {mode}"),
            }),
            ["value", "followPath"] => on("follows a path", "no longer follows a path"),
            ["value", key @ ("transitionIn" | "transitionOut")] => {
                let what = if key == "transitionIn" { "transition in" } else { "transition out" };
                Some(match self.at(&path).map(|side| side.is_some_and(Value::is_truthy)) {
                    [false, _] => format!("{what} added"),
                    [_, false] => format!("{what} removed"),
                    _ => format!("{what} changed"),
                })
            }
            ["value", "color" | "labelColor"] => Some("new label color".into()),
            ["value", "dur"] => self.numbers(&path).and_then(|[was, is]| longer(is - was, self.fps)),
            ["value", "w" | "h"] => {
                let [w, h] = ["w", "h"].map(|key| self.numbers(&["value", key]).map(|of| said(&Value::Number(of[1]))));
                Some(format!("now {} × {}", w?, h?))
            }
            ["value", "fps" | "fpsRational"] => self.numbers(&["value", "fps"]).map(|[_, is]| format!("now {} fps", (is * 100.).round() / 100.)),
            ["value", "bg" | "backgroundFill"] => Some("new background".into()),
            ["value", "audioGain"] => self.numbers(&path).and_then(louder),
            ["media"] => Some("replaced with another file".into()),
            _ => None,
        };
        known.or_else(|| self.plainly(&path, part))
    }
    /// Whether that is all that changed about an effect.
    fn alone(&self, list: &str, id: &str) -> bool {
        let of = |path: &&Vec<String>| matches!(&path[..], [_, one, other, ..] if one == list && other == id);
        crate::project_merge::differing(self.files[0], self.files[1]).iter().filter(of).count() == 1
    }
    /// The one setting of an effect that changed.
    fn dial(&self, effect: &str, path: &[&str], part: &Part) -> String {
        let what = part.name.split_once(": ").map_or_else(String::new, |(_, what)| small(what));
        let of = format!("{effect} {what}");
        if let Some(animated) = animated(&of, self.at(path)) {
            return animated;
        }
        self.either(path, "up", "down").map_or_else(|| format!("{effect} adjusted"), |way| format!("{of} {way}"))
    }
    /// Where a layer stands, and how.
    fn transform(&self, key: &str) -> Option<String> {
        let key = channel_key(key);
        let (what, axis) = key.split_once('.').unwrap_or((key, ""));
        let under = ["value", "p"];
        let axes = ["x", "y", "z"].map(|axis| format!("{what}.{axis}"));
        let axes: Vec<&str> = axes.iter().map(String::as_str).chain([what]).collect();
        let label = if what == "anchor" { "anchor point" } else { what };
        if let Some(moving) = self.moving(label, &under, &axes) {
            return Some(moving);
        }
        let by = |axis: usize| self.numbers(&["value", "p", axes[axis]]).map_or(0., |[was, is]| is - was);
        match what {
            "position" => {
                let (x, y, z) = (by(0), by(1), by(2));
                // What is hardly there beside the rest is not named.
                let most = x.abs().max(y.abs());
                let named = |by: f64, less: &'static str, more: &'static str| {
                    (by != 0. && by.abs() * 8. >= most).then_some(if by < 0. { less } else { more })
                };
                let ways: Vec<&str> = [named(y, "up", "down"), named(x, "left", "right")].into_iter().flatten().collect();
                Some(match &ways[..] {
                    [] if z != 0. => "moved in depth".into(),
                    ways => format!("moved {}", ways.join(" and ")),
                })
            }
            "scale" => {
                let grown = |axis: usize| {
                    let [was, is] = self.numbers(&["value", "p", axes[axis]])?;
                    (was != is).then_some((was, is))
                };
                let (x, y) = (grown(0).or_else(|| grown(3)), grown(1).or_else(|| grown(3)));
                let (was, is) = x.or(y)?;
                if (was < 0.) != (is < 0.) {
                    return Some("flipped".into());
                }
                let (more, less) = match (x, y) {
                    (Some((a, b)), Some((c, d))) if (b.abs() > a.abs()) == (d.abs() > c.abs()) => ("larger", "smaller"),
                    (Some(_), Some(_)) => return Some("now another shape".into()),
                    (Some(_), None) => ("wider", "narrower"),
                    _ => ("taller", "less tall"),
                };
                let much = if was == 0. { 0. } else { ((is / was - 1.) * 100.).abs().round() };
                let way = if is.abs() > was.abs() { more } else { less };
                Some(if much < 1. { way.to_owned() } else { format!("{much}% {way}") })
            }
            "rotation" => {
                let [was, is] = self.numbers(&["value", "p", key])?;
                let turned = said(&Value::Number((is - was).abs()));
                Some(if matches!(axis, "x" | "y") { format!("rotated {turned}° in 3D") } else { format!("rotated {turned}°") })
            }
            "opacity" => {
                let [was, is] = self.numbers(&["value", "p", key])?;
                Some(format!("opacity {} to {}%", if is > was { "up" } else { "down" }, said(&Value::Number(is))))
            }
            "anchor" => Some("anchor point moved".into()),
            "skew" => Some("skewed".into()),
            "dofFocus" => Some("focus moved".into()),
            "dofBlur" => self.either(&["value", "p", key], "more blur behind the focus", "less blur behind the focus"),
            _ => None,
        }
    }
    /// What a layer shows, says or plays; `now` is what the app calls it now.
    fn content(&self, key: &str, now: Option<&str>) -> Option<String> {
        let path = ["value", "d", key];
        let sides = self.at(&path);
        let on = |on: &str, off: &str| Some(if is_on(sides[1]) { on } else { off }.to_owned());
        let either = |up: &str, down: &str| self.either(&path, up, down);
        let text = matches!(self.layer, Some("text" | "caption" | "captions"));
        let moving = |what: &str| animated(what, sides);
        match key {
            "text" => moving("text").or_else(|| Some("new text".into())),
            "gain" | "audioGain" => moving("volume").or_else(|| louder(self.numbers(&path)?)),
            "asset" => Some(now.map_or_else(|| "replaced with another file".into(), |name| format!("replaced with {name}"))),
            "comp" => Some(now.map_or_else(|| "replaced".into(), |name| format!("now shows {name}"))),
            "font" => now.map(|font| format!("now in {font}")),
            "weight" => moving("weight").or_else(|| either("bolder", "lighter")),
            "align" => now.map(|side| format!("aligned {}", side.to_lowercase())),
            "size" if text => moving("text size").or_else(|| either("larger text", "smaller text")),
            "tracking" => moving("letter spacing").or_else(|| either("letters further apart", "letters closer together")),
            "leading" => moving("line spacing").or_else(|| either("lines further apart", "lines closer together")),
            "color" => moving("color").or_else(|| Some("new color".into())),
            "strokeColor" => moving("outline color").or_else(|| Some("new outline color".into())),
            "stroke" => moving("outline").or_else(|| either("thicker outline", "thinner outline")),
            "w" => moving("width").or_else(|| either("wider", "narrower")),
            "h" => moving("height").or_else(|| either("taller", "less tall")),
            "shape" => Some("now another shape".into()),
            "points" => moving("shape").or_else(|| Some("redrawn".into())),
            "radius" | "radiusTL" | "radiusTR" | "radiusBL" | "radiusBR" => {
                moving("corners").or_else(|| either("rounder corners", "sharper corners"))
            }
            "smoothing" => either("smoother corners", "plainer corners"),
            "independentCorners" => on("each corner on its own", "all corners alike"),
            "speed" => moving("speed").or_else(|| Some(format!("{}% speed", (self.numbers(&path)?[1] * 100.).round()))),
            "timeRemap" | "sourceTime" => Some("time remapped".into()),
            "trim" => {
                let [was, is] = self.numbers(&path)?;
                Some(format!("slipped {}", long(is - was, self.fps)))
            }
            "reverse" => on("reversed", "plays forward again"),
            "fadeIn" | "fadeOut" => {
                let way = if key == "fadeIn" { "in" } else { "out" };
                let is = sides[1].map(constant).and_then(Value::as_f64).unwrap_or(0.);
                Some(if is > 0. { format!("fades {way} over {}", long(is, self.fps)) } else { format!("no longer fades {way}") })
            }
            "audioMuted" => on("muted", "no longer muted"),
            "pan" => moving("pan").or_else(|| {
                Some(match self.numbers(&path)?[1] {
                    0. => "panned to the middle",
                    side if side < 0. => "panned left",
                    _ => "panned right",
                }.into())
            }),
            "preservePitch" => on("keeps its pitch", "no longer keeps its pitch"),
            _ => None,
        }
    }
    /// For what has no words of its own: what the app calls it, and what
    /// became of it.
    fn plainly(&self, path: &[&str], part: &Part) -> Option<String> {
        let sides = self.at(path);
        let what = small(&part.name);
        Some(match sides.map(|side| side.map(constant)) {
            _ if held(sides[0]) != Held::Still || held(sides[1]) != Held::Still => animated(&what, sides)?,
            [_, Some(Value::Bool(on))] => format!("{what} {}", if *on { "on" } else { "off" }),
            _ => format!("{what} changed"),
        })
    }
}
