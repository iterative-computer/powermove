//! Static character formatting. The renderer applies overlapping ranges in
//! document order, independently for each property. Indices are UTF-16.
use super::{CommandError, Cx, Map, Value, values};
use std::ops::Range;

fn bounds(style: &Value) -> Option<Range<usize>> {
    Some(values::num(style, "start")? as usize..values::num(style, "end")? as usize)
}

fn animated(channel: &Value) -> bool {
    channel
        .get("kf")
        .and_then(Value::as_array)
        .is_some_and(|keys| !keys.is_empty())
        || values::text(channel, "expr").is_some_and(|expr| !expr.is_empty())
}

/// The first character's effective value and whether any selected character
/// differs. Evaluate animated channels at the caller's playhead. Visit only
/// style boundaries, including uncovered gaps that inherit the layer value.
pub fn selection_value(
    styles: &[Value],
    range: Range<usize>,
    field: &str,
    base: Value,
    mut evaluate: impl FnMut(&str) -> Option<Value>,
) -> (Value, bool) {
    let mut changes = Vec::new();
    let mut resolved = vec![base];
    for style in styles {
        let Some(span) = bounds(style) else { continue };
        let (start, end) = (span.start.max(range.start), span.end.min(range.end));
        if start >= end {
            continue;
        }
        let Some(p) = style.get("p") else { continue };
        let Some((key, channel)) = (if matches!(field, "weight" | "fontAxis.wght") {
            p.get("fontAxis.wght")
                .map(|v| ("fontAxis.wght", v))
                .or_else(|| p.get("weight").map(|v| ("weight", v)))
        } else {
            p.get(field).map(|v| (field, v))
        }) else {
            continue;
        };
        let value = values::text(style, "id")
            .filter(|_| animated(channel))
            .and_then(|id| evaluate(&format!("ts.{id}.{key}")))
            .unwrap_or_else(|| channel.get("v").unwrap_or(channel).clone());
        let i = resolved.len();
        resolved.push(value);
        changes.push((start, i, true));
        changes.push((end, i, false));
    }
    changes.sort_unstable();
    let mut active = std::collections::BTreeSet::from([0]);
    let mut first = 0;
    let mut at = range.start;
    for (boundary, i, add) in changes {
        let current = *active.last().unwrap();
        if at == range.start {
            first = current;
        }
        if boundary > at && resolved[current] != resolved[first] {
            return (resolved[first].clone(), true);
        }
        if add {
            active.insert(i);
        } else {
            active.remove(&i);
        }
        at = boundary;
    }
    let mixed = at < range.end && resolved[*active.last().unwrap()] != resolved[first];
    (resolved[first].clone(), mixed)
}

pub(super) fn apply(
    cx: &mut Cx<'_>,
    layer_id: &str,
    range: Range<usize>,
    field: &str,
    value: &Value,
) -> Result<(), CommandError> {
    let (loc, mut layer) = cx.layer_mut_checked(layer_id)?;
    if values::text(&layer, "type") != Some("text") {
        return Err(CommandError::Invalid("Not a text layer".into()));
    }
    let valid = match field {
        "font" | "color" => value.as_str().is_some_and(|s| !s.trim().is_empty()),
        "italic" => value.as_bool().is_some(),
        "size" => value.as_f64().is_some_and(|n| n.is_finite() && n >= 4.),
        "weight" | "tracking" => value.as_f64().is_some_and(f64::is_finite),
        _ => {
            field.starts_with("fontAxis.")
                && super::super::channels::can_animate_content(&layer, field)
                && value.as_f64().is_some_and(f64::is_finite)
        }
    };
    if !valid || range.is_empty() {
        return Err(CommandError::Invalid("Invalid character formatting".into()));
    }
    let d = layer
        .get("d")
        .ok_or_else(|| CommandError::Invalid("Missing text".into()))?;
    if let Some(text) = d.get("text").and_then(static_text)
        && range.end > text.encode_utf16().count()
    {
        return Err(CommandError::Invalid("The selected text changed".into()));
    }
    // Legacy layout already paints per-glyph colors. Keep its line breaks
    // and baselines until a style actually needs native shaping.
    if field != "color" && values::num(&layer, "compat").unwrap_or(1.) < 2. {
        let mut path = loc.path();
        path.push("compat".into());
        cx.set(path, Value::Number(2.))?;
    }
    let mut styles = match values::obj(&mut layer)
        .get_mut("d")
        .and_then(Value::as_object_mut)
        .and_then(|d| d.remove("styles"))
    {
        Some(Value::Array(styles)) => styles,
        None | Some(Value::Null) => Vec::new(),
        _ => return Err(CommandError::Invalid("Invalid text styles".into())),
    };
    let weight = matches!(field, "weight" | "fontAxis.wght");
    // Keep an existing range's other properties and animation intact.
    // Only the last range is guaranteed to win every overlap.
    let reuse = styles.last().is_some_and(|style| {
        bounds(style) == Some(range.clone())
            && style.get("p").and_then(Value::as_object).is_some_and(|p| {
                !p.get(field).is_some_and(animated)
                    && !(weight
                        && ["weight", "fontAxis.wght"]
                            .iter()
                            .any(|k| p.get(*k).is_some_and(animated)))
            })
    });
    if !reuse {
        let mut style = Map::new();
        style.insert("id", values::s(&crate::new_id("ts")));
        style.insert("start", Value::Number(range.start as f64));
        style.insert("end", Value::Number(range.end as f64));
        style.insert("p", Value::Object(Map::new()));
        styles.push(Value::Object(style));
    }
    let p = values::obj(styles.last_mut().unwrap())
        .get_mut("p")
        .unwrap();
    let p = values::obj(p);
    if weight {
        // Face matching uses weight, variable fonts also apply the wght coordinate.
        p.insert("weight", values::property(value.clone()));
        p.insert("fontAxis.wght", values::property(value.clone()));
    } else {
        p.insert(field, values::property(value.clone()));
    }
    let mut path = loc.path();
    path.extend(["d".into(), "styles".into()]);
    cx.replace(path, Value::Array(styles))
}

fn static_text(value: &Value) -> Option<&str> {
    if animated(value) {
        return None;
    }
    value.get("v").unwrap_or(value).as_str()
}

/// A layer may store static text directly or in a materialized channel.
/// Keyframed and expression-driven text share ranges across frames.
pub(in crate::commands) fn rebase_text(layer: &mut Value, next: &Value) {
    let Some(new) = static_text(next) else { return };
    let Some(d) = layer
        .as_object_mut()
        .and_then(|l| l.get_mut("d"))
        .and_then(Value::as_object_mut)
    else {
        return;
    };
    if !d
        .get("styles")
        .and_then(Value::as_array)
        .is_some_and(|s| !s.is_empty())
    {
        return;
    }
    let Some(old) = d
        .get("text")
        .and_then(static_text)
        .filter(|old| *old != new)
    else {
        return;
    };
    let old = old.to_owned();
    if let Some(styles) = d.get_mut("styles").and_then(Value::as_array_mut) {
        rebase(styles, &old, new);
    }
}

/// Adjust ranges for a contiguous replacement. A replacement inherits the
/// first replaced character. An insertion inherits the character on its left.
fn rebase(styles: &mut Vec<Value>, old: &str, new: &str) {
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf16())
        .sum();
    let old_len = old.encode_utf16().count();
    let new_len = new.encode_utf16().count();
    let suffix = old
        .chars()
        .rev()
        .zip(new.chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf16())
        .sum::<usize>()
        .min(old_len.min(new_len) - prefix);
    let (before, after) = (old_len - suffix, new_len - suffix);
    let map = |pos: usize| {
        if pos < prefix || pos == 0 || (pos == prefix && before > prefix) {
            pos
        } else if pos >= before {
            after + (pos - before)
        } else {
            after
        }
    };
    styles.retain_mut(|style| {
        let Some(span) = bounds(style) else {
            return true;
        };
        let (start, end) = (map(span.start), map(span.end));
        if start >= end {
            return false;
        }
        let style = values::obj(style);
        style.insert("start", Value::Number(start as f64));
        style.insert("end", Value::Number(end as f64));
        true
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_ranges_follow_static_channels_but_are_shared_by_animated_text() {
        let mut layer = pm_model::json::parse(r#"{"d":{"text":{"v":"Hello World","kf":[],"expr":null},"styles":[{"start":6,"end":11}]}}"#).unwrap();
        let first = |l: &Value| bounds(&l.get("d")?.get("styles")?.as_array()?[0]);
        rebase_text(&mut layer, &values::property("Hi World".into()));
        assert_eq!(first(&layer), Some(3..8));
        for channel in [
            r#"{"v":"Hi World","kf":[{}]}"#,
            r#"{"v":"Hi World","kf":[],"expr":"this.value"}"#,
        ] {
            values::obj(values::obj(&mut layer).get_mut("d").unwrap())
                .insert("text", pm_model::json::parse(channel).unwrap());
            rebase_text(&mut layer, &"World".into());
            assert_eq!(first(&layer), Some(3..8));
        }
    }

    #[test]
    fn character_ranges_move_with_unicode_edits_and_disappear_when_deleted() {
        let mut styles =
            vec![pm_model::json::parse(r#"{"id":"a","start":1,"end":3,"p":{}}"#).unwrap()];
        rebase(&mut styles, "A😀B", "xxA😀B");
        assert_eq!(bounds(&styles[0]), Some(3..5));
        rebase(&mut styles, "xxA😀B", "xxAabcB");
        assert_eq!(bounds(&styles[0]), Some(3..6));
        rebase(&mut styles, "xxAabcB", "xxAabB");
        assert_eq!(bounds(&styles[0]), Some(3..5));
        rebase(&mut styles, "xxAabB", "xxAB");
        assert!(styles.is_empty());
    }

    #[test]
    fn character_readout_respects_later_overrides_animated_values_and_gaps() {
        let styles = pm_model::json::parse(
            r#"[{"id":"a","start":1,"end":7,"p":{"size":{"v":20,"kf":[]}}},
            {"id":"b","start":2,"end":4,"p":{"size":{"v":8,"kf":[{}]}}},
            {"id":"c","start":3,"end":6,"p":{"italic":true}}]"#,
        )
        .unwrap();
        let read = |range| {
            selection_value(
                styles.as_array().unwrap(),
                range,
                "size",
                10.0.into(),
                |key| {
                    assert_eq!(key, "ts.b.size");
                    Some(30.0.into())
                },
            )
        };
        assert_eq!(read(0..1), (10.0.into(), false));
        assert_eq!(read(1..7), (20.0.into(), true));
        assert_eq!(read(2..4), (30.0.into(), false));
        assert_eq!(read(2..5), (30.0.into(), true));
        assert_eq!(read(4..7), (20.0.into(), false));
        assert_eq!(read(4..8), (20.0.into(), true));
    }
}
