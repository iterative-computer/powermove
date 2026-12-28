//! Reading and changing an extension's source by its parts. A panel is
//! hundreds of lines; an agent changing one button needs ten of them, and
//! everything it reads it carries for the rest of the run.
use crate::{Error, Result};
use pm_runtime_v8::{Outline, Part, outline};
use serde_json::{Value, json};
use std::fmt::Write as _;

/// Declarations this short are listed by name only.
const SMALL: usize = 3;
/// A declaration this long shows what is inside it.
const LONG: usize = 40;

fn line_of(source: &str, at: usize) -> usize {
    source.as_bytes()[..at.min(source.len())].iter().filter(|b| **b == b'\n').count() + 1
}
pub fn is_code(path: &str) -> bool {
    [".ts", ".tsx", ".js", ".jsx"].iter().any(|kind| path.ends_with(kind))
}
/// The first sentence of the comment above a part.
fn said(source: &str, part: &Part) -> String {
    let text = source[part.comment..part.start]
        .lines()
        .map(|line| line.trim().trim_start_matches(['/', '*']).trim_end_matches("*/").trim())
        .collect::<Vec<_>>()
        .join(" ");
    let text = text.trim();
    let first = text.split(". ").next().unwrap_or(text);
    match first.char_indices().nth(90) {
        Some((at, _)) => format!(" — {}…", &first[..at]),
        None if first.is_empty() => String::new(),
        None => format!(" — {first}"),
    }
}
/// One file's map: a line per part with its lines, inner parts under the long
/// ones, runs of small declarations on one line.
pub fn map(path: &str, source: &str, inner: bool) -> String {
    let lines = source.lines().count();
    let mut out = format!("{path} ({lines} lines)\n");
    if !is_code(path) {
        return out;
    }
    let Outline { parts, problems, .. } = outline(source, path);
    for problem in &problems {
        let _ = writeln!(out, "  does not parse: {problem}");
    }
    let mut small: Vec<&Part> = Vec::new();
    let flush = |small: &mut Vec<&Part>, out: &mut String| {
        if let (Some(first), Some(last)) = (small.first(), small.last()) {
            let names = small.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ");
            let _ = writeln!(out, "  {}-{} {names}", line_of(source, first.start), line_of(source, last.end));
        }
        small.clear();
    };
    let mut open = false;
    for part in &parts {
        let (from, to) = (line_of(source, part.start), line_of(source, part.end));
        let long = to + 1 - from;
        if part.depth == 0 {
            open = inner && long >= LONG;
            if long <= SMALL {
                small.push(part);
                continue;
            }
            flush(&mut small, &mut out);
            let _ = writeln!(out, "  {from}-{to} {}{}", part.head, said(source, part));
        } else if open && part.depth <= 3 {
            // By the name it is read with, without the owner's repeated.
            let owner = parts.iter().rev().find(|p| p.depth == 0 && p.start <= part.start).map_or(0, |p| p.name.len() + 1);
            let _ = writeln!(out, "  {}{from}-{to} .{}", "  ".repeat(part.depth), &part.name[owner..]);
        }
    }
    flush(&mut small, &mut out);
    out
}

/// A part by its name, by the end of its name when only one ends so
/// (`rename` for `Panel.rename`), or by its place under its owner.
fn find<'a>(outline: &'a Outline, name: &str) -> std::result::Result<&'a Part, String> {
    if let Some(part) = outline.parts.iter().find(|part| part.name == name) {
        return Ok(part);
    }
    let owner = name.split_once('.');
    let ends: Vec<&Part> = outline
        .parts
        .iter()
        .filter(|part| {
            part.name.strip_suffix(name).is_some_and(|rest| rest.ends_with('.'))
                || owner.is_some_and(|(first, last)| {
                    part.name.strip_prefix(first).is_some_and(|rest| rest.starts_with('.') && rest.ends_with(&format!(".{last}")))
                })
        })
        .collect();
    match ends.as_slice() {
        [one] => Ok(one),
        [] => {
            let asked = name.rsplit('.').next().unwrap_or(name).to_lowercase();
            let near: Vec<&str> = outline
                .parts
                .iter()
                .filter(|part| part.name.to_lowercase().contains(&asked))
                .map(|part| part.name.as_str())
                .take(6)
                .collect();
            let near = if near.is_empty() {
                let tops = outline.parts.iter().filter(|p| p.depth == 0).map(|p| p.name.as_str());
                tops.take(30).collect::<Vec<_>>().join(", ")
            } else {
                near.join(", ")
            };
            Err(format!("no part \"{name}\"; there are: {near}"))
        }
        many => Err(format!(
            "\"{name}\" names {} parts; write one of: {}",
            many.len(),
            many.iter().map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}
/// The start of the line `at` is on, so a part keeps its own indentation.
fn line_start(source: &str, at: usize) -> usize {
    let start = source[..at].rfind('\n').map_or(0, |n| n + 1);
    if source[start..at].trim().is_empty() { start } else { at }
}

/// Only the wanted parts of a file, each under a line saying where it is.
/// A part is a name, `"imports"`, or `[from, to]` lines.
pub fn read(path: &str, source: &str, wanted: &[Value]) -> Result<String> {
    let found = outline(source, path);
    let mut out = String::new();
    let mut missing = Vec::new();
    for part in wanted {
        let (from, to, name) = match part {
            Value::String(name) if name == "imports" => (0, found.imports_end, name.clone()),
            Value::String(name) => match find(&found, name) {
                Ok(part) => (line_start(source, part.comment), part.end, part.name.clone()),
                Err(message) => {
                    missing.push(message);
                    continue;
                }
            },
            Value::Array(lines) if lines.len() == 2 => {
                let (Some(from), Some(to)) = (lines[0].as_u64(), lines[1].as_u64()) else {
                    return Err(Error::invalid("Lines are [from, to], counted from 1."));
                };
                let at = |line: u64| {
                    source.split_inclusive('\n').take(line as usize).map(str::len).sum::<usize>()
                };
                (at(from.max(1) - 1), at(to.max(from)), "lines".to_owned())
            }
            _ => return Err(Error::invalid("A part is its name, \"imports\" or [from, to] lines.")),
        };
        let text = source[from..to].trim_end_matches('\n');
        let first = line_of(source, from);
        let last = first + text.matches('\n').count();
        let _ = write!(out, "{}// {path}:{first}-{last} {name}\n{text}\n", if out.is_empty() { "" } else { "\n" });
    }
    if missing.is_empty() {
        return Ok(out);
    }
    if out.is_empty() {
        return Err(Error::invalid(format!("{path}: {}", missing.join("; "))));
    }
    let _ = write!(out, "\n// Not found: {}\n", missing.join("; "));
    Ok(out)
}

/// Applies each edit to the text the ones before it left. What cannot be
/// applied is reported and the others stand, so nothing has to be sent twice.
pub fn edit(path: &str, source: &str, edits: &[Value]) -> (String, Vec<String>) {
    let mut text = source.to_owned();
    let mut failed = Vec::new();
    for (index, edit) in edits.iter().enumerate() {
        match apply(path, &text, edit) {
            Ok(next) => text = next,
            Err(message) => failed.push(format!("edit {} of {}: {message}", index + 1, edits.len())),
        }
    }
    (text, failed)
}
fn apply(path: &str, source: &str, edit: &Value) -> std::result::Result<String, String> {
    let text = |key: &str| edit[key].as_str();
    let splice = |from: usize, to: usize, with: &str| format!("{}{with}{}", &source[..from], &source[to..]);
    if let Some(find) = text("find") {
        let with = text("replace").ok_or("say what stands there instead in replace (\"\" removes it)")?;
        if find.is_empty() {
            return Err("find is empty".into());
        }
        let count = source.matches(find).count();
        if edit["all"] == true && count > 0 {
            return Ok(source.replace(find, with));
        }
        return match count {
            1 => Ok(source.replacen(find, with, 1)),
            0 => match loosely(source, find) {
                Ok((from, to)) => Ok(splice(from, to, with)),
                Err(message) => Err(message),
            },
            many => {
                let lines: Vec<String> = source
                    .match_indices(find)
                    .take(8)
                    .map(|(at, _)| line_of(source, at).to_string())
                    .collect();
                Err(format!("{:?} is there {many} times (lines {}): add a neighbouring line, or all: true", short(find), lines.join(", ")))
            }
        };
    }
    let found = outline(source, path);
    if let Some(name) = text("part") {
        let part = find(&found, name)?;
        let comment = line_start(source, part.comment);
        // Code beside it on its line is another part's, and stays.
        let beside = !source[..comment].is_empty() && !source[..comment].ends_with('\n');
        let follows = code_after(source, part.end);
        let after = match follows {
            Some(next) => next,
            None => source[part.end..].find('\n').map_or(source.len(), |n| part.end + n + 1),
        };
        if let Some(with) = text("replace") {
            let with = with.trim_end_matches('\n');
            if with.is_empty() {
                return Ok(match (beside, follows) {
                    // The last one on a line: the line goes on ending there.
                    (true, None) => splice(source[..comment].trim_end_matches([' ', '\t']).len(), part.end, ""),
                    (_, Some(next)) => splice(part.comment, next, ""),
                    (false, None) => splice(comment, after, ""),
                });
            }
            // Its comment stays unless the new text brings one.
            let start = if with.trim_start().starts_with("/*") || with.trim_start().starts_with("//") {
                part.comment
            } else {
                part.start
            };
            let first = with.trim_start();
            return Ok(splice(start, part.end, first));
        }
        let own_line = |at: usize, with: &str| {
            let gap = if source[..at].is_empty() || source[..at].ends_with('\n') { "" } else { "\n" };
            splice(at, at, &format!("{gap}{}\n", with.trim_end_matches('\n')))
        };
        if let Some(with) = text("before") {
            return Ok(own_line(comment, with));
        }
        if let Some(with) = text("after") {
            return Ok(own_line(after, with));
        }
        return Err("with part, pass replace, before or after".into());
    }
    if let Some(with) = text("import") {
        return Ok(splice(found.imports_end, found.imports_end, &format!("{}\n", with.trim_end_matches('\n'))));
    }
    if let Some(with) = text("end") {
        let gap = if source.is_empty() || source.ends_with('\n') { "" } else { "\n" };
        return Ok(format!("{source}{gap}{}\n", with.trim_end_matches('\n')));
    }
    Err("an edit is { find, replace, all? }, { part, replace | before | after }, { import } or { end }".into())
}
/// Where other code goes on in the line a part ends on; a comment there is
/// the part's own.
fn code_after(source: &str, end: usize) -> Option<usize> {
    let line = source[end..].split('\n').next().unwrap_or_default();
    let rest = line.trim_start_matches([';', ',', ' ', '\t', '\r']);
    let comment = rest.starts_with("//") || (rest.starts_with("/*") && rest.trim_end().find("*/") == Some(rest.trim_end().len() - 2));
    (!rest.is_empty() && !comment).then(|| end + line.len() - rest.len())
}
fn short(text: &str) -> String {
    let line = text.trim().lines().next().unwrap_or_default().trim();
    line.chars().take(70).collect()
}
/// The same lines with other indentation, when only one place has them;
/// otherwise the lines nearest to what was meant.
fn loosely(source: &str, wanted: &str) -> std::result::Result<(usize, usize), String> {
    let wanted: Vec<&str> = wanted.trim_matches('\n').lines().map(str::trim).collect();
    let mut at = 0;
    let lines: Vec<(usize, &str)> = source
        .split_inclusive('\n')
        .map(|line| {
            let start = at;
            at += line.len();
            (start, line)
        })
        .collect();
    let same: Vec<usize> = (0..lines.len().saturating_sub(wanted.len().max(1) - 1))
        .filter(|&i| wanted.iter().enumerate().all(|(n, w)| lines[i + n].1.trim() == *w))
        .collect();
    if let ([i], false) = (same.as_slice(), wanted.iter().all(|w| w.is_empty())) {
        let (start, first) = lines[*i];
        let (end, last) = lines[i + wanted.len() - 1];
        // Its own indentation and line end stay.
        return Ok((start + first.len() - first.trim_start().len(), end + last.trim_end().len()));
    }
    let words = |line: &str| -> std::collections::BTreeSet<String> {
        line.split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() > 2).map(str::to_owned).collect()
    };
    let asked = wanted.iter().max_by_key(|w| w.len()).copied().unwrap_or_default();
    let target = words(asked);
    let near = lines
        .iter()
        .enumerate()
        .map(|(n, (_, line))| (words(line).intersection(&target).count(), n))
        .max_by_key(|(score, n)| (*score, usize::MAX - n))
        .filter(|(score, _)| *score > 0 && *score * 2 >= target.len());
    Err(match near {
        Some((_, n)) => {
            let around: String = lines[n.saturating_sub(1)..(n + 2).min(lines.len())].iter().map(|(_, l)| *l).collect();
            format!("{:?} is not there; nearest, line {}:\n{}", short(asked), n + 1, around.trim_end())
        }
        None => format!("{:?} is not there", short(asked)),
    })
}
/// The lines holding `wanted`, each under the part it is in, while `left`
/// allows more.
pub fn search(path: &str, source: &str, wanted: &str, left: &mut usize) -> String {
    let mut out = String::new();
    if !source.contains(wanted) {
        return out;
    }
    let found = outline(source, path);
    let mut last = "";
    let mut at = 0;
    for (n, line) in source.split_inclusive('\n').enumerate() {
        let start = at;
        at += line.len();
        if !line.contains(wanted) {
            continue;
        }
        if *left == 0 {
            out.push_str("  … more; search for something longer\n");
            break;
        }
        *left -= 1;
        let inside = found.parts.iter().filter(|p| p.comment <= start + line.len() && start < p.end).next_back();
        let name = inside.map_or("", |part| part.name.as_str());
        if out.is_empty() || name != last {
            let _ = writeln!(out, "{path} {name}");
            last = name;
        }
        let _ = writeln!(out, "  {} {}", n + 1, line.trim().chars().take(180).collect::<String>());
    }
    out
}
/// What an edit or a write left behind: how long the file is and whether it
/// still parses.
pub fn report(path: &str, text: &str) -> Value {
    let problems = if is_code(path) { outline(text, path).problems } else { vec![] };
    let mut out = json!({"path": path, "lines": text.lines().count()});
    if !problems.is_empty() {
        out["problems"] = json!(problems);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const PANEL: &str = "import { h } from \"powermove/runtime\";\n\nconst GAP = 8;\nconst TALL = 20;\n/** One row. More. */\nexport function Row({ name }: { name: string }) {\n  const label = [\n    name,\n  ];\n  return <text>{label}</text>;\n}\nexport function Other() {\n  return null;\n  // end\n}\n";

    #[test]
    fn a_map_names_each_part_with_its_lines() {
        let map = map("p/index.tsx", PANEL, true);
        assert_eq!(map, "p/index.tsx (15 lines)\n  3-4 GAP, TALL\n  6-11 Row({ name }) — One row\n  12-15 Other()\n");
    }
    #[test]
    fn parts_and_lines_are_read_alone() {
        let text = read("p/index.tsx", PANEL, &[json!("Other"), json!([3, 4])]).unwrap();
        assert_eq!(text, "// p/index.tsx:12-15 Other\nexport function Other() {\n  return null;\n  // end\n}\n\n// p/index.tsx:3-4 lines\nconst GAP = 8;\nconst TALL = 20;\n");
        let inner = read("p/index.tsx", PANEL, &[json!("label")]).unwrap();
        assert!(inner.starts_with("// p/index.tsx:7-9 Row.label\n"), "{inner}");
        let mut left = 9;
        assert_eq!(search("p/index.tsx", PANEL, "name", &mut left), "p/index.tsx Row\n  6 export function Row({ name }: { name: string }) {\np/index.tsx Row.label\n  8 name,\n");
        let missing = read("p/index.tsx", PANEL, &[json!("Rows")]).unwrap_err().to_string();
        assert!(missing.contains("GAP, TALL, Row, Other"), "{missing}");
    }
    #[test]
    fn edits_apply_in_order_and_say_what_did_not_fit() {
        let (text, failed) = edit("p/index.tsx", PANEL, &[
            json!({"find": "const GAP = 8;", "replace": "const GAP = 6;"}),
            // Other indentation is still the same place.
            json!({"find": "return null;\n// end", "replace": "return <div />;"}),
            json!({"part": "Row", "replace": "export function Row() {\n  return null;\n}"}),
            json!({"import": "import { Field } from \"powermove/live\";"}),
            json!({"part": "Other", "before": "const NEW = 1;"}),
            json!({"find": "const GAP = 8;", "replace": ""}),
        ]);
        assert_eq!(text, "import { h } from \"powermove/runtime\";\nimport { Field } from \"powermove/live\";\n\nconst GAP = 6;\nconst TALL = 20;\n/** One row. More. */\nexport function Row() {\n  return null;\n}\nconst NEW = 1;\nexport function Other() {\n  return <div />;\n}\n");
        assert_eq!(failed.len(), 1);
        assert!(failed[0].starts_with("edit 6 of 6: \"const GAP = 8;\" is not there; nearest, line 4:"), "{failed:?}");
        assert!(report("p/index.tsx", "const a = ;").get("problems").is_some());
    }
    #[test]
    fn a_part_that_shares_its_line_leaves_its_neighbours() {
        let line = "// Both.\nexport const a = 1; export const b = 2; export const c = 3;\nconst last = 4; // four";
        let one = |edit: Value| {
            let (text, failed) = super::edit("p/index.tsx", line, &[edit]);
            assert!(failed.is_empty(), "{failed:?}");
            assert!(report("p/index.tsx", &text).get("problems").is_none(), "{text}");
            text
        };
        let last = "\nconst last = 4; // four";
        let gone = |part: &str| one(json!({"part": part, "replace": ""}));
        assert_eq!(gone("a"), format!("export const b = 2; export const c = 3;{last}"));
        assert_eq!(gone("b"), format!("// Both.\nexport const a = 1; export const c = 3;{last}"));
        assert_eq!(gone("c"), format!("// Both.\nexport const a = 1; export const b = 2;{last}"));
        // Alone on its line, the comment beside it goes too.
        assert_eq!(gone("last"), line.strip_suffix("const last = 4; // four").unwrap());
        let new = "const x = 0;";
        assert_eq!(
            one(json!({"part": "a", "after": new})),
            format!("// Both.\nexport const a = 1; \n{new}\nexport const b = 2; export const c = 3;{last}")
        );
        assert_eq!(
            one(json!({"part": "b", "before": new})),
            format!("// Both.\nexport const a = 1; \n{new}\nexport const b = 2; export const c = 3;{last}")
        );
        assert_eq!(one(json!({"part": "last", "after": new})), format!("{line}\n{new}\n"));
    }
}
