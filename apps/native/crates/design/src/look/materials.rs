//! Materials (slice 5): the drawn, procedural surfaces of the timeline and
//! the viewer take parameters from a look, never code. Each field is an
//! input the renderer already has; an unset field keeps the stock value, so
//! a look that names no material draws today's pixels.
//!
//! - `playhead`: `color`, `width` (the line, pt) and `head` (the pin, pt).
//!   The paused timeline, the playing CALayer head and the ruler's hit reach
//!   all read [`crate::Tokens::playhead`], so they cannot disagree.
//! - `strip`: `radius`, the clip and layer strips' corner (pt), in place of
//!   the stock quarter-height corner.
//! - `guides`: `color` (thirds and centre) and `safe` (safe areas), drawn
//!   over the picture in the editing viewer and the popout alike. They sit
//!   on footage, not on the panel, so no contrast floor applies; the stock
//!   alpha stays so the picture reads through.
//!
//! A layer resolves field by field, later layer wins (root, then the
//! panel's surface, then the panel), as the control recipes do.
use super::{Paint, hex};
use crate::Tokens;
use serde_json::{Value, json};

/// The playhead's ranges: a hairline to a bold line; a pin a little smaller
/// or larger than stock (11).
const WIDTH: (f64, f64) = (0.5, 4.);
const HEAD: (f64, f64) = (7., 17.);
/// A strip corner: square to well rounded (taller strips cap it themselves).
const RADIUS: (f64, f64) = (0., 12.);

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct PlayheadLayer {
    color: Option<Paint>,
    width: Option<f32>,
    head: Option<f32>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct StripLayer {
    radius: Option<f32>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct GuidesLayer {
    color: Option<Paint>,
    safe: Option<Paint>,
}

/// One layer's materials.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Layer {
    playhead: PlayheadLayer,
    strip: StripLayer,
    guides: GuidesLayer,
}

fn fields<'a>(value: &'a Value, at: &str, example: &str) -> Result<&'a serde_json::Map<String, Value>, String> {
    value
        .as_object()
        .ok_or_else(|| format!("{at} needs an object such as {example}."))
}
fn number(value: &Value, at: &str, (low, high): (f64, f64)) -> Result<f32, String> {
    value
        .as_f64()
        .filter(|v| v.is_finite() && (low..=high).contains(v))
        .map(|v| v as f32)
        .ok_or_else(|| format!("{at} needs a number of points from {low} to {high}."))
}

impl Layer {
    pub(super) fn parse(materials: &Value, at: &str) -> Result<Self, String> {
        let mut out = Layer::default();
        for (kind, value) in fields(materials, at, "{ playhead: { color: \"#e0e0e0\" } }")? {
            let at = format!("{at}.{kind}");
            match kind.as_str() {
                "playhead" => {
                    for (field, v) in fields(value, &at, "{ color: \"#e0e0e0\", width: 1 }")? {
                        let at = format!("{at}.{field}");
                        match field.as_str() {
                            "color" => out.playhead.color = Some(Paint::parse(v, &at)?),
                            "width" => out.playhead.width = Some(number(v, &at, WIDTH)?),
                            "head" => out.playhead.head = Some(number(v, &at, HEAD)?),
                            _ => return Err(format!("{at}: unknown field. A playhead sets: color, width, head.")),
                        }
                    }
                }
                "strip" => {
                    for (field, v) in fields(value, &at, "{ radius: 2 }")? {
                        let at = format!("{at}.{field}");
                        match field.as_str() {
                            "radius" => out.strip.radius = Some(number(v, &at, RADIUS)?),
                            _ => return Err(format!("{at}: unknown field. A strip sets: radius.")),
                        }
                    }
                }
                "guides" => {
                    for (field, v) in fields(value, &at, "{ color: \"#ffcc00\" }")? {
                        let at = format!("{at}.{field}");
                        match field.as_str() {
                            "color" => out.guides.color = Some(Paint::parse(v, &at)?),
                            "safe" => out.guides.safe = Some(Paint::parse(v, &at)?),
                            _ => return Err(format!("{at}: unknown field. Guides set: color, safe.")),
                        }
                    }
                }
                _ => return Err(format!("{at}: unknown material. Materials reach: playhead, strip, guides.")),
            }
        }
        Ok(out)
    }
    pub(super) fn json(&self) -> Value {
        let mut out = serde_json::Map::new();
        let mut put = |kind: &str, entries: Vec<(&str, Option<Value>)>| {
            let m: serde_json::Map<String, Value> =
                entries.into_iter().filter_map(|(k, v)| Some((k.to_owned(), v?))).collect();
            if !m.is_empty() {
                out.insert(kind.into(), Value::Object(m));
            }
        };
        let p = &self.playhead;
        put("playhead", vec![
            ("color", p.color.as_ref().map(Paint::json)),
            ("width", p.width.map(Value::from)),
            ("head", p.head.map(Value::from)),
        ]);
        put("strip", vec![("radius", self.strip.radius.map(Value::from))]);
        let g = &self.guides;
        put("guides", vec![
            ("color", g.color.as_ref().map(Paint::json)),
            ("safe", g.safe.as_ref().map(Paint::json)),
        ]);
        Value::Object(out)
    }
}

/// Resolved materials for one scope: `None` keeps the renderer's stock value.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Materials {
    pub playhead: Playhead,
    pub strip: Strip,
    pub guides: Guides,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Playhead {
    pub color: Option<u32>,
    pub line: Option<f32>,
    pub head: Option<f32>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Strip {
    pub radius: Option<f32>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Guides {
    pub color: Option<u32>,
    pub safe: Option<u32>,
}

/// The playhead colour a layer stack names, before the floor.
fn playhead_paint<'a>(layers: &[&'a Layer]) -> Option<&'a Paint> {
    layers.iter().filter_map(|l| l.playhead.color.as_ref()).next_back()
}

/// Folds `layers` (earliest first), later wins per field. A playhead colour
/// under the non-text floor against the timeline's panel keeps the stock one.
pub(super) fn resolve(layers: &[&Layer], t: &Tokens) -> Materials {
    let last = |f: &dyn Fn(&Layer) -> Option<f32>| layers.iter().filter_map(|l| f(l)).next_back();
    let paint = |f: &dyn Fn(&Layer) -> Option<&Paint>| {
        layers.iter().filter_map(|l| f(l)).next_back().map(|p| p.resolve(t))
    };
    Materials {
        playhead: Playhead {
            color: playhead_paint(layers)
                .map(|p| p.resolve(t))
                .filter(|&c| crate::color::contrast(c, t.colors.panel) >= super::NON_TEXT_FLOOR),
            line: last(&|l| l.playhead.width),
            head: last(&|l| l.playhead.head),
        },
        strip: Strip { radius: last(&|l| l.strip.radius) },
        guides: Guides {
            color: paint(&|l| l.guides.color.as_ref()),
            safe: paint(&|l| l.guides.safe.as_ref()),
        },
    }
}

/// Why a material paint in these layers is not drawn.
pub(super) fn diagnostics(layers: &[&Layer], t: &Tokens) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(paint) = playhead_paint(layers) {
        let c = paint.resolve(t);
        let ratio = crate::color::contrast(c, t.colors.panel);
        if ratio < super::NON_TEXT_FLOOR {
            out.push(format!(
                "playhead.color {} is {ratio:.2}:1 against the panel ({}); the playhead keeps {}:1, so the stock colour draws.",
                hex(c),
                hex(t.colors.panel),
                super::NON_TEXT_FLOOR
            ));
        }
    }
    out
}

impl Materials {
    /// The effective values a renderer draws with, for the read topic.
    pub fn json(&self, t: &Tokens) -> Value {
        let p = t.playhead();
        let source = |set: bool| if set { "look" } else { "stock" };
        json!({
            "playhead": {"color": hex(p.color), "width": p.line, "head": p.head,
                "source": source(self.playhead != Playhead::default())},
            "strip": {"radius": self.strip.radius, "source": source(self.strip.radius.is_some())},
            "guides": {"color": self.guides.color.map(hex), "safe": self.guides.safe.map(hex),
                "source": source(self.guides != Guides::default())},
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::look::Recipes;
    use crate::{Accessibility, Scheme, Tokens};
    use serde_json::{Value, json};
    use std::sync::Arc;

    fn dark() -> Tokens {
        Tokens::new(Scheme::Dark, Accessibility::default())
    }
    fn look(theme: Value) -> Tokens {
        dark().with_recipes(Arc::new(Recipes::parse(&theme).unwrap()))
    }

    /// No material named: every material reads exactly as stock, in both
    /// appearances, so the paused head, the playing head and strips keep
    /// their pixels.
    #[test]
    fn stock_materials_are_todays_values() {
        for scheme in [Scheme::Dark, Scheme::Light] {
            let t = Tokens::new(scheme, Accessibility::default());
            let themed = t.clone().with_recipes(Arc::new(Recipes::parse(&json!({"controls":{"checkbox":{"ink":"#ff3b30"}}})).unwrap()));
            for t2 in [themed.panel("timeline"), themed.panel("viewer"), t.panel("timeline")] {
                assert_eq!(t2.playhead(), t.playhead());
                assert_eq!(t2.strip_radius(22.), t.strip_radius(22.));
                assert_eq!(t2.look.styles.materials, Default::default());
            }
            let p = t.playhead();
            assert_eq!((p.color, p.line, p.head), (t.colors.accent, t.metrics.border, 11.));
        }
    }

    /// Precedence: root, then the panel's surface, then the panel; later
    /// wins per field, and a scope stays inside its panels.
    #[test]
    fn materials_fold_field_by_field_in_scope_order() {
        let t = look(json!({
            "materials": {"playhead": {"color": "#e0e0e0", "width": 2}, "strip": {"radius": 1}},
            "scopes": {
                "timeline": {"materials": {"playhead": {"head": 15}}},
                "panel:timeline": {"materials": {"playhead": {"color": "#30d158"}}},
                "viewer": {"materials": {"guides": {"color": "#ffcc00"}}}
            }
        }));
        let window = t.playhead();
        assert_eq!((window.color, window.line, window.head), (0xe0e0e0, 2., 11.));
        let tl = t.panel("timeline");
        let p = tl.playhead();
        assert_eq!((p.color, p.line, p.head), (0x30d158, 2., 15.), "panel colour, root width, surface pin");
        assert_eq!(tl.strip_radius(22.), 1.);
        assert_eq!(tl.look.styles.materials.guides, Default::default(), "the viewer scope stays out");
        assert_eq!(t.panel("viewer").look.styles.materials.guides.color, Some(0xffcc00));
        assert_eq!(t.panel("mixer").playhead().head, 11., "the timeline scope stays out");
        // A strip radius never passes a capsule.
        assert_eq!(look(json!({"materials":{"strip":{"radius":12}}})).strip_radius(10.), 5.);
    }

    /// Hit geometry follows the look: the ruler grabs the playhead across
    /// its pin, and paused and playing hosts place the same pin and line.
    #[test]
    fn playhead_hit_reach_and_geometry_follow_the_look() {
        let stock = dark().playhead();
        let big = look(json!({"materials":{"playhead":{"head":17,"width":3}}})).playhead();
        assert_eq!(stock.reach(), 7.5);
        assert_eq!(big.reach(), 10.5);
        let (pin, line) = big.geometry(100., 24., 200.);
        assert_eq!(pin, [91.5, 6., 17., 17.]);
        assert_eq!(line, [98.5, 22., 3., 178.]);
        // The pin's point rests one point above the ruler's foot.
        assert_eq!(pin[1] + pin[3], 24. - big.head_foot as f64);
        let (pin, line) = stock.geometry(100., 24., 200.);
        assert_eq!((pin, line), ([94.5, 12., 11., 11.], [99.5, 22., 1., 178.]));
    }

    #[test]
    fn a_playhead_under_the_floor_keeps_stock_and_says_why() {
        let t = dark();
        let near = crate::color::mix(t.colors.panel, 0xffffff, 0.04);
        let r = Recipes::parse(&json!({"materials":{"playhead":{"color":format!("#{near:06x}"),"head":13}}})).unwrap();
        let themed = t.clone().with_recipes(Arc::new(r.clone()));
        assert_eq!(themed.playhead().color, t.colors.accent);
        assert_eq!(themed.playhead().head, 13., "the other fields still apply");
        let d = r.diagnostics(None, &t);
        assert!(d.len() == 1 && d[0].starts_with("playhead.color"), "{d:?}");
    }

    #[test]
    fn invalid_materials_are_refused_with_the_valid_names() {
        for (theme, says) in [
            (json!({"materials":{"wheel":{}}}), "Materials reach: playhead, strip, guides"),
            (json!({"materials":{"playhead":{"style":"line"}}}), "playhead sets: color, width, head"),
            (json!({"materials":{"playhead":{"width":9}}}), "from 0.5 to 4"),
            (json!({"materials":{"playhead":{"head":"big"}}}), "from 7 to 17"),
            (json!({"materials":{"strip":{"radius":-1}}}), "from 0 to 12"),
            (json!({"materials":{"guides":{"color":"yellow"}}}), "colour token"),
            (json!({"materials":{"guides":{"thirds":"#ffffff"}}}), "Guides set: color, safe"),
            (json!({"scopes":{"timeline":{"materials":{"strip":{"edge":1}}}}}), "scopes.timeline.materials.strip.edge"),
            (json!({"materials":[]}), "needs an object"),
        ] {
            let error = Recipes::parse(&theme).unwrap_err();
            assert!(error.contains(says), "{theme}: {error}");
        }
    }

    #[test]
    fn the_read_names_materials_as_written_and_in_effect() {
        let r = Recipes::parse(&json!({"materials":{"playhead":{"color":"colors.text","head":13},"guides":{"safe":"#FFFFFF"}}})).unwrap();
        assert_eq!(r.recipe_json(None)["materials"], json!({"playhead":{"color":"colors.text","head":13.0},"guides":{"safe":"#ffffff"}}));
        let t = dark().with_recipes(Arc::new(r));
        let read = t.look.styles.materials.json(&t);
        assert_eq!(read["playhead"]["color"], format!("#{:06x}", t.colors.text));
        assert_eq!(read["playhead"]["source"], "look");
        assert_eq!(read["strip"]["source"], "stock");
        assert_eq!(read["guides"]["safe"], "#ffffff");
    }
}
