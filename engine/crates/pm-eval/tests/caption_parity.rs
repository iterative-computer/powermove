//! Replays `tests/vectors/caption-vectors.json.gz`, recorded
//! from the TypeScript captions model,
//! layout, and rasterizer frame under bun: style normalization, tokens, word
//! timings, layout, placement, word states, cue lookup, and whole frames
//! (stored, normalized, and missing styles; idle bounds; throws).
//!
//! Text is measured by the same synthetic canvas on both sides ([`Synth`]),
//! which depends on every part of the font string and the letter spacing.
//! Numbers compare within plan section 25's evaluation tolerance; the test
//! reports how many are bit identical.

use std::collections::BTreeMap;
use std::io::Read;

use pm_eval::captions::{self, Align, WordAnimation};
use pm_model::json::{Value, parse};

#[path = "support/caption_replay.rs"]
mod caption_replay;
#[path = "support/layer_replay.rs"]
mod layer_replay;

use layer_replay::V;

fn load() -> Value {
    let mut text = String::new();
    flate2::read::GzDecoder::new(&include_bytes!("vectors/caption-vectors.json.gz")[..])
        .read_to_string(&mut text)
        .unwrap();
    parse(&text).unwrap()
}

#[derive(Default)]
struct Stats {
    numbers: usize,
    exact: usize,
    max_error: f64,
    values: usize,
    failures: Vec<String>,
    ops: BTreeMap<String, usize>,
}

impl Stats {
    fn same(&mut self, ours: &V, want: &V) -> bool {
        match (ours, want) {
            (V::N(a), V::N(b)) => {
                self.numbers += 1;
                if a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan()) {
                    self.exact += 1;
                    return true;
                }
                if !a.is_finite() || !b.is_finite() {
                    return false;
                }
                let e = (a - b).abs();
                let ok = e <= 1e-9 + 1e-9 * b.abs();
                if ok {
                    self.max_error = self.max_error.max(e / (1.0 + b.abs()));
                }
                ok
            }
            (V::A(a), V::A(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| self.same(x, y))
            }
            (V::O(a), V::O(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .all(|(k, x)| b.get(k).is_some_and(|y| self.same(x, y)))
            }
            // The legacy throws are engine TypeErrors (JavaScriptCore's
            // messages); the port throws a TypeError with its own text.
            (V::Throw(a), V::Throw(_)) => {
                self.values += 1;
                a.starts_with("TypeError")
            }
            (a, b) => {
                self.values += 1;
                a == b
            }
        }
    }
}
/// What the reference has since gained, worked out from its own numbers: its
/// margin holds a grown word, and now also the neighbours that word moves
/// out, by half the widest word's growth; and the words a pop has shown so
/// far stand where a line of just them would.
fn since_the_reference(op: &str, case: &Value, want: &V) -> V {
    let mut want = want.clone();
    let V::O(result) = &mut want else { return want };
    let Some(V::O(frame)) = result.get_mut("frame").filter(|_| op == "frame") else {
        return want;
    };
    let content = caption_replay::node(case, "content");
    let style = captions::frame_style(content.get("style"));
    let pop = style.word_animation == WordAnimation::Pop;
    let growth = (style.highlight_scale / 100.0).max(if pop { 1.1 } else { 1.0 });
    let shown: Vec<bool> = list(&mut frame.get_mut("states").unwrap().clone())
        .iter_mut()
        .map(|state| *number(state, "alpha") > 0.0)
        .collect();
    let layout = frame.get_mut("layout").unwrap();
    let (size, width) = (*number(layout, "size"), *number(layout, "width"));
    let mut widest = 0.0f64;
    for line in list(field(layout, "lines")) {
        let words = list(field(line, "words"));
        // Where each word is, how wide, and whether it shows.
        let places: Vec<(f64, f64, bool)> = words
            .iter_mut()
            .map(|w| {
                let index = *number(w, "index") as usize;
                let shows = shown.get(index).is_some_and(|s| *s);
                (*number(w, "x"), *number(w, "width"), shows)
            })
            .collect();
        widest = places.iter().fold(widest, |most, place| most.max(place.1));
        let mut seen = places.iter().filter(|place| place.2);
        let Some(first) = seen.next().filter(|_| pop && places.iter().any(|p| !p.2)) else {
            continue;
        };
        let last = seen.last().unwrap_or(first);
        let (left, right) = (first.0, last.0 + last.1);
        let shift = match style.align {
            Align::Left => -left,
            Align::Center => (width - left - right) / 2.0,
            Align::Right => width - right,
        };
        words.iter_mut().for_each(|w| *number(w, "x") += shift);
    }
    let room = style.stroke + size * (growth - 1.0) + 4.0;
    let Some(V::N(margin)) = frame.get_mut("margin") else {
        panic!("a margin")
    };
    assert_eq!(*margin, room.ceil(), "the reference's margin");
    if style.highlight || style.word_animation != WordAnimation::None {
        *margin = (room + (widest + 2.0 * style.stroke) * (growth - 1.0) / 2.0).ceil();
    }
    want
}

fn field<'v>(v: &'v mut V, key: &str) -> &'v mut V {
    match v {
        V::O(fields) => fields.get_mut(key).unwrap(),
        _ => panic!("{key}: {v:?}"),
    }
}

fn number<'v>(v: &'v mut V, key: &str) -> &'v mut f64 {
    match field(v, key) {
        V::N(n) => n,
        other => panic!("{key}: {other:?}"),
    }
}

fn list(v: &mut V) -> &mut Vec<V> {
    match v {
        V::A(items) => items,
        _ => panic!("{v:?}"),
    }
}

#[test]
fn captions_match_typescript() {
    let vectors = load();
    let mut stats = Stats::default();
    caption_replay::replay(&vectors, &mut |op, case, ours, want| {
        *stats.ops.entry(op.to_owned()).or_default() += 1;
        let want = &since_the_reference(op, case, want);
        if !stats.same(&ours, want) && stats.failures.len() < 30 {
            stats.failures.push(format!(
                "{op} {}: ours {ours:?}, want {want:?}",
                pm_model::json::to_canonical_string(case)
                    .chars()
                    .take(600)
                    .collect::<String>()
            ));
        }
    });
    eprintln!(
        "caption vectors: {} numbers ({} bit-identical, max relative error {:.3e}), {} other values",
        stats.numbers, stats.exact, stats.max_error, stats.values
    );
    eprintln!("ops: {:?}", stats.ops);
    for f in &stats.failures {
        eprintln!("  {f}");
    }
    assert!(
        stats.failures.is_empty(),
        "{} mismatches",
        stats.failures.len()
    );
}
