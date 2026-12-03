//! Self-contained pages of a value too big for one script return (w234: the
//! pages were text slices that parsed only once joined).
//!
//! A value is split at its largest array. Each page is the value itself with
//! that array cut to the page's run of items, so every page parses alone and
//! keeps the keys around the items. A dialogue read (an object whose `words`
//! sit beside `lines`, `gaps`, `fillers`, … that point at words by index)
//! pages by word: each page holds a run of words with the sentence lines,
//! gaps, fillers, restarts and cues of those words.
use serde_json::{Map, Value, json};

/// Arrays beside `words` whose items point at a word: by index (a tuple's
/// first number, or the named field), else by time (`start`).
const BY_WORD: &[&str] = &[
    "lines",
    "gaps",
    "fillers",
    "restarts",
    "retakes",
    "cues",
    "lengthened",
    "relocated",
    "holes",
    // Word indices said over another voice (w242: the whole list rode on
    // every page): each on its word's page.
    "overlapped",
];

fn size(v: &Value) -> usize {
    v.to_string().len()
}

/// The path (keys and indices) of the largest array at most four levels
/// down that holds two items or more.
fn largest(v: &Value) -> Option<Vec<Value>> {
    fn walk(v: &Value, path: &mut Vec<Value>, best: &mut Option<(usize, Vec<Value>)>) {
        if path.len() > 4 {
            return;
        }
        match v {
            Value::Array(a) => {
                if a.len() >= 2 {
                    let n = size(v);
                    if best.as_ref().is_none_or(|(m, _)| n > *m) {
                        *best = Some((n, path.clone()));
                    }
                }
                for (i, x) in a.iter().enumerate().take(64) {
                    path.push(json!(i));
                    walk(x, path, best);
                    path.pop();
                }
            }
            Value::Object(o) => {
                for (k, x) in o {
                    path.push(json!(k));
                    walk(x, path, best);
                    path.pop();
                }
            }
            _ => {}
        }
    }
    let mut best = None;
    walk(v, &mut vec![], &mut best);
    best.map(|(_, p)| p)
}

fn at_mut<'a>(v: &'a mut Value, path: &[Value]) -> Option<&'a mut Value> {
    path.iter().try_fold(v, |v, k| match k {
        Value::String(k) => v.get_mut(k.as_str()),
        Value::Number(i) => v.get_mut(i.as_u64()? as usize),
        _ => None,
    })
}

fn path_text(path: &[Value]) -> String {
    let mut out = String::new();
    for k in path {
        match k {
            Value::String(k) if out.is_empty() => out.push_str(k),
            Value::String(k) => {
                out.push('.');
                out.push_str(k);
            }
            other => out.push_str(&format!("[{other}]")),
        }
    }
    out
}

/// One page: the value with its largest array cut to `items` (first and
/// last position, of `of`); `words` names the first and last word index of
/// a dialogue page.
pub struct Piece {
    pub value: Value,
    pub part: Option<String>,
    pub items: Option<(usize, usize)>,
    pub of: Option<usize>,
    pub words: Option<(i64, i64)>,
}

/// A word's index: a tuple's leading number, else its position.
fn word_index(w: &Value, k: usize) -> i64 {
    w.as_array()
        .and_then(|t| t.first())
        .and_then(Value::as_i64)
        .unwrap_or(k as i64)
}
fn word_start(w: &Value) -> Option<f64> {
    match w {
        Value::Array(t) => t.get(2).and_then(Value::as_f64),
        Value::Object(o) => o.get("start").and_then(Value::as_f64),
        _ => None,
    }
}
/// Which word an item beside the words points at, or when it happens.
fn item_word(key: &str, item: &Value) -> (Option<i64>, Option<f64>) {
    let num = |v: Option<&Value>| v.and_then(Value::as_i64);
    let index = match item {
        Value::Number(n) => n.as_i64(),
        Value::Array(t) => num(t.first()).or_else(|| num(t.get(1))),
        Value::Object(o) => match key {
            "gaps" => num(o.get("afterWord")).or_else(|| num(o.get("beforeWord"))),
            "fillers" | "lengthened" | "relocated" => num(o.get("word")),
            "cues" => num(o.get("fromWord")),
            "restarts" => o
                .get("deliveries")
                .and_then(|d| d.get(0))
                .and_then(|d| num(d.get(0))),
            "retakes" => o
                .get("deliveries")
                .and_then(|d| d.get(0))
                .and_then(|d| num(d.get("fromWord"))),
            _ => None,
        },
        _ => None,
    };
    let time = match item {
        Value::Array(t) => t.get(2).and_then(Value::as_f64),
        Value::Object(o) => o.get("start").and_then(Value::as_f64),
        _ => None,
    };
    (index, time)
}

/// What stands in for a part on another page: never an empty list.
fn elsewhere(x: &Value) -> String {
    match x {
        Value::Array(a) => format!("<{} items, on another page>", a.len()),
        Value::Object(o) => format!("<{} keys, on another page>", o.len()),
        Value::String(t) => format!("<text, {} chars, on another page>", t.chars().count()),
        other => format!("<{} bytes, on another page>", size(other)),
    }
}

/// The scalars of an object (and of the objects along `path`): the frame a
/// page keeps when everything else went on earlier pages.
fn bare(v: &Value, path: &[Value]) -> Value {
    match v {
        Value::Object(o) => {
            let mut out = Map::new();
            for (k, x) in o {
                if path.first().and_then(Value::as_str) == Some(k.as_str()) {
                    out.insert(k.clone(), bare(x, &path[1..]));
                } else if !x.is_array() && !x.is_object() && size(x) <= 200 {
                    out.insert(k.clone(), x.clone());
                } else {
                    // Said, never blanked (w242: a list left out read as `[]`,
                    // so agents took pm.skills.list() for empty).
                    out.insert(k.clone(), json!(elsewhere(x)));
                }
            }
            Value::Object(out)
        }
        Value::Array(a) => match path.first().and_then(Value::as_u64) {
            Some(i) => {
                let mut out = vec![Value::Null; a.len().min(i as usize + 1)];
                if let Some(x) = a.get(i as usize) {
                    out[i as usize] = bare(x, &path[1..]);
                }
                Value::Array(out)
            }
            None => json!([]),
        },
        other => other.clone(),
    }
}

/// Every page of `value`, each at most about `budget` bytes. `from` (a
/// dialogue read) starts at that word index: words and items before it are
/// left out.
pub fn pages(value: &Value, budget: usize, from: Option<i64>) -> Vec<Piece> {
    if size(value) <= budget && from.is_none() {
        return vec![Piece {
            value: value.clone(),
            part: None,
            items: None,
            of: None,
            words: None,
        }];
    }
    let Some(path) = largest(value) else {
        // No array to split: the text, in pieces (each a JSON string).
        let text = value.to_string();
        let mut out = vec![];
        let mut at = 0;
        while at < text.len() {
            let mut to = (at + budget).min(text.len());
            while !text.is_char_boundary(to) {
                to -= 1;
            }
            out.push(Piece {
                value: json!({ "text": &text[at..to] }),
                part: None,
                items: None,
                of: None,
                words: None,
            });
            at = to;
        }
        return out;
    };
    let mut skeleton = value.clone();
    let list = at_mut(&mut skeleton, &path)
        .map(Value::take)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    *at_mut(&mut skeleton, &path).unwrap() = json!([]);
    let parent_path = &path[..path.len().saturating_sub(1)];
    let dialogue = !path.is_empty()
        && path.last().and_then(Value::as_str) == Some("words")
        && at_mut(&mut skeleton.clone(), parent_path)
            .and_then(|p| p.as_object().cloned())
            .is_some_and(|p| {
                BY_WORD
                    .iter()
                    .any(|k| p.get(*k).is_some_and(Value::is_array))
            });
    // A dialogue read: each word's items, by index or by time.
    let mut buckets: Vec<Vec<(String, Value)>> = vec![vec![]; list.len()];
    let mut ahead: Vec<(String, Value)> = vec![];
    let indices: Vec<i64> = list
        .iter()
        .enumerate()
        .map(|(k, w)| word_index(w, k))
        .collect();
    let starts: Vec<Option<f64>> = list.iter().map(word_start).collect();
    if dialogue {
        let parent = at_mut(&mut skeleton, parent_path).unwrap();
        for key in BY_WORD {
            let Some(items) = parent
                .get_mut(*key)
                .filter(|x| x.is_array())
                .map(Value::take)
            else {
                continue;
            };
            parent[*key] = json!([]);
            for item in items.as_array().into_iter().flatten() {
                let (index, time) = item_word(key, item);
                let pos = match (index, time) {
                    (Some(i), _) => {
                        if from.is_some_and(|f| i < f) {
                            continue;
                        }
                        indices.iter().rposition(|x| *x <= i)
                    }
                    (None, Some(t)) => {
                        if from.is_some_and(|f| {
                            indices
                                .iter()
                                .position(|x| *x >= f)
                                .and_then(|p| starts[p])
                                .is_some_and(|s| t < s - 1e-6)
                        }) {
                            continue;
                        }
                        starts
                            .iter()
                            .rposition(|s| s.is_some_and(|s| s <= t + 1e-6))
                    }
                    (None, None) => None,
                };
                match pos {
                    Some(p) => buckets[p].push(((*key).to_owned(), item.clone())),
                    None => ahead.push(((*key).to_owned(), item.clone())),
                }
            }
        }
    }
    let first = from.map_or(0, |f| {
        indices.iter().position(|x| *x >= f).unwrap_or(list.len())
    });
    let mut out = vec![];
    // The rest of the value on pages of its own first when it is large.
    let frame = if size(&skeleton) > budget / 2 {
        // The rest's pages say where the split list (and a dialogue read's
        // lists beside its words) went, rather than showing them empty.
        let mut rest = skeleton.clone();
        *at_mut(&mut rest, &path).unwrap() =
            json!(format!("<{} items of {}, on the pages that follow>", list.len(), path_text(&path)));
        if dialogue && let Some(parent) = at_mut(&mut rest, parent_path) {
            for key in BY_WORD {
                if parent.get(*key).is_some_and(Value::is_array) {
                    parent[*key] = json!("<with their words, on the pages that follow>");
                }
            }
        }
        out.extend(pages(&rest, budget, None));
        bare(&skeleton, &path)
    } else {
        skeleton
    };
    let frame_size = size(&frame) + 160;
    let mut k = first;
    while k < list.len() || (k == first && out.is_empty()) {
        let mut room = budget.saturating_sub(frame_size);
        let mut items: Vec<(String, Value)> = if k == first {
            std::mem::take(&mut ahead)
        } else {
            vec![]
        };
        room = room.saturating_sub(items.iter().map(|(_, v)| size(v) + 1).sum());
        let start = k;
        while k < list.len() {
            let n = size(&list[k]) + 1 + buckets[k].iter().map(|(_, v)| size(v) + 1).sum::<usize>();
            if n > room && k > start {
                break;
            }
            room = room.saturating_sub(n);
            items.extend(buckets[k].iter().cloned());
            k += 1;
        }
        let mut page = frame.clone();
        if k > start && size(&list[start]) > budget {
            // One item past a page alone: its own pages, one after another.
            for sub in pages(&list[start], budget, None) {
                let mut p = page.clone();
                *at_mut(&mut p, &path).unwrap() = json!([sub.value]);
                out.push(Piece {
                    value: p,
                    part: Some(path_text(&path)),
                    items: Some((start, start)),
                    of: Some(list.len()),
                    words: None,
                });
            }
            continue;
        }
        *at_mut(&mut page, &path).unwrap() = Value::Array(list[start..k].to_vec());
        if dialogue && let Some(parent) = at_mut(&mut page, parent_path) {
            for (key, item) in items {
                if let Some(a) = parent.get_mut(key.as_str()).and_then(Value::as_array_mut) {
                    a.push(item);
                }
            }
        }
        let words = (dialogue && k > start).then(|| (indices[start], indices[k - 1]));
        out.push(Piece {
            value: page,
            part: Some(path_text(&path)),
            items: (k > start).then(|| (start, k - 1)),
            of: Some(list.len()),
            words,
        });
        if k == start {
            break;
        }
    }
    out
}

/// A page as `pm.result.page(n)` returns it: where it sits among the pages,
/// which items of which part it holds, and its value.
pub fn described(piece: &Piece, n: usize, count: usize) -> Value {
    let mut out = json!({ "page": n, "pages": count });
    if let Some(part) = &piece.part {
        out["part"] = json!(part);
    }
    if let Some((a, b)) = piece.items {
        out["items"] = json!([a, b]);
    }
    if let Some(of) = piece.of {
        out["of"] = json!(of);
    }
    if let Some((a, b)) = piece.words {
        out["words"] = json!([a, b]);
    }
    out["value"] = piece.value.clone();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_list_comes_in_pages_that_each_parse_and_hold_it_once() {
        let v = json!({ "name": "x", "rows": (0..3000).map(|i| format!("row {i}")).collect::<Vec<_>>() });
        let ps = pages(&v, 4000, None);
        assert!(ps.len() > 5);
        let mut all = vec![];
        for p in &ps {
            assert!(size(&p.value) <= 4200, "{}", size(&p.value));
            assert_eq!(p.value["name"], "x");
            all.extend(p.value["rows"].as_array().unwrap().iter().cloned());
        }
        assert_eq!(all.len(), 3000);
        assert_eq!(all[2999], "row 2999");
    }

    #[test]
    fn a_dialogue_read_pages_by_word_with_its_lines_and_gaps() {
        let words: Vec<Value> = (0..1200)
            .map(|i| {
                json!([
                    i,
                    if i % 10 == 9 { "end." } else { "word" },
                    i as f64 * 0.3,
                    i as f64 * 0.3 + 0.2
                ])
            })
            .collect();
        let lines: Vec<Value> = (0..120)
            .map(|l| {
                json!([
                    l * 10,
                    l as f64 * 3.,
                    l as f64 * 3. + 2.9,
                    "word word word word word word word word word end."
                ])
            })
            .collect();
        let gaps: Vec<Value> = (0..120)
            .map(|l| {
                json!([
                    l * 10 + 9,
                    l * 10 + 10,
                    l as f64 * 3. + 2.9,
                    l as f64 * 3. + 3.,
                    "quiet"
                ])
            })
            .collect();
        let v =
            json!({ "asset": "a", "words": words, "lines": lines, "gaps": gaps, "speakers": 1 });
        let ps = pages(&v, 6000, None);
        assert!(ps.len() >= 3);
        let mut n = 0;
        for p in &ps {
            let (a, b) = p.words.unwrap();
            let ws = p.value["words"].as_array().unwrap();
            assert_eq!(ws.len() as i64, b - a + 1);
            for l in p.value["lines"].as_array().unwrap() {
                let i = l[0].as_i64().unwrap();
                assert!(i >= a && i <= b);
            }
            assert!(
                !p.value["lines"].as_array().unwrap().is_empty(),
                "every page has its lines"
            );
            assert_eq!(p.value["asset"], "a");
            n += ws.len();
        }
        assert_eq!(n, 1200);
        // Overlapped words (plain indices) sit on their word's page only.
        let mut with = v.clone();
        with["overlapped"] = json!([3, 4, 700, 1100]);
        let ps = pages(&with, 6000, None);
        let mut seen = vec![];
        for p in &ps {
            let (a, b) = p.words.unwrap();
            for i in p.value["overlapped"].as_array().unwrap() {
                let i = i.as_i64().unwrap();
                assert!(i >= a && i <= b, "{i} on page {a}..{b}");
                seen.push(i);
            }
        }
        assert_eq!(seen, [3, 4, 700, 1100]);
        // From a word index: the words and lines before it are left out.
        let from = pages(&v, 6000, Some(505));
        assert_eq!(from[0].words.unwrap().0, 505);
        assert!(
            from[0].value["lines"]
                .as_array()
                .unwrap()
                .iter()
                .all(|l| l[0].as_i64().unwrap() >= 505)
        );
    }

    /// w242: a list split off on a later level of paging read as `[]` on
    /// page 1 (an agent took pm.skills.list() for empty). Every list is on
    /// a page whole or in runs, and no page shows one as empty.
    #[test]
    fn no_page_shows_a_list_it_split_off_as_empty() {
        let skills: Vec<Value> = (0..11)
            .map(|i| json!({"name": format!("skill-{i}"), "description": "d".repeat(150), "source": "stock", "bytes": 4000}))
            .collect();
        let words: Vec<Value> = (0..1177).map(|i| json!([i, "word", i as f64 * 0.3, i as f64 * 0.3 + 0.2])).collect();
        let v = json!({
            "assets": [{"id": "a", "name": "IMG.MOV"}, {"id": "b", "name": "x"}],
            "guide": "g".repeat(11_000),
            "skills": skills,
            "understanding": [{"asset": "a", "transcript": {"text": "t".repeat(6000), "words": words.clone()}, "dialogue": {"words": words, "gaps": (0..63).map(|i| json!([i * 10, i * 10 + 1, 1.0, 1.5, "quiet"])).collect::<Vec<_>>()}}],
        });
        let ps = pages(&v, 12 * 1024, None);
        let mut names = std::collections::BTreeSet::new();
        for p in &ps {
            let text = p.value.to_string();
            assert!(!text.contains("\"skills\":[]"), "a page shows skills empty: {}", &text[..text.len().min(400)]);
            if let Some(a) = p.value.get("skills").and_then(Value::as_array) {
                for s in a {
                    names.insert(s["name"].as_str().unwrap().to_owned());
                }
            }
            // The text pieces of the rest, too.
            if let Some(t) = p.value.get("text").and_then(Value::as_str) {
                assert!(!t.contains("\"skills\":[]"), "{t}");
                for i in 0..11 {
                    if t.contains(&format!("\"skill-{i}\"")) {
                        names.insert(format!("skill-{i}"));
                    }
                }
            }
        }
        assert_eq!(names.len(), 11, "every skill is on a page");
    }

    #[test]
    fn a_large_rest_goes_first_and_the_list_pages_keep_its_scalars() {
        let v = json!([{ "asset": "a", "transcript": { "text": "t".repeat(9000), "words": (0..900).map(|i| json!({"text": "w", "start": i, "end": i})).collect::<Vec<_>>() } }]);
        let ps = pages(&v, 5000, None);
        assert!(ps.iter().all(|p| size(&p.value) <= 10_000));
        assert!(ps.iter().any(|p| {
            p.value[0]["transcript"]["words"]
                .as_array()
                .is_some_and(|w| !w.is_empty())
        }));
        assert!(
            ps.iter()
                .filter(|p| p.part.is_some())
                .all(|p| p.value[0]["asset"] == "a")
        );
    }
}
