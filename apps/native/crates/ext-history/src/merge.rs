//! Three-way merge of two sides' files against the version they share: whole
//! files by path, text files line by line. Anything both sides changed in
//! ways that can't be combined is a clash, never a guess.
//!
//! manifest.json is the one file read for what it says: when its lines clash
//! its keys merge one by one, and against a release the fields it owns are
//! never a side's edit.
use crate::{File, Files};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

/// The manifest at the top of every extension.
const MANIFEST: &str = "manifest.json";
/// Manifest fields a release owns: publishing writes them into what uploads
/// (its version, and a fork's lineage), and an update brings its own. A side
/// whose manifest differs from the base only in these made no edit to it.
const RELEASE_OWNED: [&str; 2] = ["version", "forkedFrom"];

/// Two texts further apart than this many changed lines aren't merged line by
/// line (bounds the work and memory of the line diff).
const MAX_EDITS: usize = 2_000;

/// Whose changes `theirs` are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sides {
    /// A release's: the manifest fields a release owns are always its own.
    Release,
    /// Someone's edits: every field is as much theirs as ours.
    People,
}
/// A path both sides changed in ways that can't be combined, with what each
/// has there (`None`: nothing).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Clash {
    /// The same for the same path and the same three versions of it: a
    /// choice made for one never settles a file that changed since.
    pub id: String,
    pub path: String,
    pub base: Option<File>,
    pub ours: Option<File>,
    pub theirs: Option<File>,
}
impl Clash {
    fn new(path: &str, base: &Files, ours: &Files, theirs: &Files) -> Self {
        let hash = |data: &[u8]| {
            gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::object::Kind::Blob, data)
                .map_or_else(|_| String::new(), |id| id.to_string())
        };
        let [base, ours, theirs] = [base, ours, theirs].map(|files| files.get(path).cloned());
        let mut key = path.to_owned();
        for file in [&base, &ours, &theirs] {
            key.push('\0');
            if let Some(file) = file {
                key.push(if file.executable { 'x' } else { '-' });
                key.push_str(&hash(&file.data));
            }
        }
        Self {
            id: hash(key.as_bytes()),
            path: path.to_owned(),
            base,
            ours,
            theirs,
        }
    }
}
/// How a clash is settled.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Choice {
    Ours,
    Theirs,
    /// What the path holds instead; `None`: nothing.
    File(Option<File>),
}
/// Choices by [`Clash::id`]. One for a clash there isn't is ignored.
pub type Choices = BTreeMap<String, Choice>;

/// `ours` and `theirs` merged against `base`, or what clashes and no choice
/// settles.
pub fn files(
    base: &Files,
    ours: &Files,
    theirs: &Files,
    sides: Sides,
    choices: &Choices,
) -> std::result::Result<Files, Vec<Clash>> {
    let paths: BTreeSet<&String> = base
        .keys()
        .chain(ours.keys())
        .chain(theirs.keys())
        .collect();
    let mut out = Files::new();
    let mut clashes = BTreeSet::new();
    // Our manifest with the release's own fields as the base has them.
    let release_owned = match (sides, base.get(MANIFEST), ours.get(MANIFEST)) {
        (Sides::Release, Some(b), Some(o)) => as_base(b, o),
        _ => None,
    };
    for path in paths {
        let (b, mut o, t) = (base.get(path), ours.get(path), theirs.get(path));
        if path == MANIFEST && release_owned.is_some() {
            o = release_owned.as_ref();
        }
        let merged = match (b, o, t) {
            _ if o == t || t == b => Some(o.cloned()),
            _ if o == b => Some(t.cloned()),
            // Both changed it. Deleted on one side, or added on both sides
            // differently (nothing to merge against), clashes.
            (Some(b), Some(o), Some(t)) => file(b, o, t)
                .or_else(|| {
                    (path == MANIFEST)
                        .then(|| manifest_keys(b, o, t, sides))
                        .flatten()
                })
                .map(Some),
            _ => None,
        };
        match merged {
            Some(Some(file)) => {
                out.insert(path.clone(), file);
            }
            Some(None) => {}
            None => {
                clashes.insert(path.clone());
            }
        }
    }
    clashes.extend(collisions(out.keys()));
    // A choice can make two paths collide that didn't before: each round
    // settles what it can of what clashes now.
    let mut settled = BTreeSet::new();
    loop {
        let before = settled.len();
        for path in clashes.difference(&settled).cloned().collect::<Vec<_>>() {
            let clash = Clash::new(&path, base, ours, theirs);
            let chosen = match choices.get(&clash.id) {
                Some(Choice::Ours) => clash.ours,
                Some(Choice::Theirs) => clash.theirs,
                Some(Choice::File(file)) => file.clone(),
                None => continue,
            };
            out.remove(&path);
            out.extend(chosen.map(|file| (path.clone(), file)));
            settled.insert(path);
        }
        let left: BTreeSet<String> = clashes.difference(&settled).cloned().collect();
        let colliding = collisions(out.keys().filter(|path| !left.contains(*path)));
        if settled.len() == before {
            let open = left.union(&colliding);
            let open: Vec<_> = open
                .map(|path| Clash::new(path, base, ours, theirs))
                .collect();
            return if open.is_empty() { Ok(out) } else { Err(open) };
        }
        clashes.extend(colliding);
    }
}

/// Paths that can't all be on this Mac's disk: a file where there is also a
/// folder of that name, and two names it takes for one (`Note.ts` here,
/// `note.ts` there).
fn collisions<'a>(paths: impl Iterator<Item = &'a String>) -> BTreeSet<String> {
    let paths: BTreeSet<&str> = paths.map(String::as_str).collect();
    let mut found: BTreeSet<String> = crate::case_clashes(paths.iter().copied())
        .into_iter()
        .collect();
    for path in &paths {
        for (at, _) in path.match_indices('/') {
            if paths.contains(&path[..at]) {
                found.insert(path[..at].to_owned());
                found.insert((*path).to_owned());
            }
        }
    }
    found
}

/// One file both sides changed: the executable bit and the contents each
/// merge on their own. Binary files can't be merged.
fn file(base: &File, ours: &File, theirs: &File) -> Option<File> {
    fn pick<T: PartialEq>(base: T, ours: T, theirs: T) -> Option<T> {
        if ours == theirs || base == theirs {
            Some(ours)
        } else if base == ours {
            Some(theirs)
        } else {
            None
        }
    }
    let executable = pick(base.executable, ours.executable, theirs.executable)?;
    let data = match pick(&base.data, &ours.data, &theirs.data) {
        Some(data) => data.clone(),
        None if [&base.data, &ours.data, &theirs.data]
            .iter()
            .any(|d| d.contains(&0)) =>
        {
            return None;
        }
        None => lines(&base.data, &ours.data, &theirs.data)?,
    };
    Some(File { data, executable })
}

fn object(file: &File) -> Option<Map<String, Value>> {
    match serde_json::from_slice(&file.data) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    }
}

/// `ours`, a manifest, with the fields a release owns as `base` has them,
/// when they differ: `base` itself when nothing else differs, else `ours`
/// with only those values written back into its text, so its lines (and the
/// person's edits on them) stay as they are. `None`: nothing to change, or
/// a text this can't rewrite (the keys then merge one by one).
fn as_base(base: &File, ours: &File) -> Option<File> {
    let (b, mut o) = (object(base)?, object(ours)?);
    let differ: Vec<&str> = RELEASE_OWNED
        .into_iter()
        .filter(|key| b.get(*key) != o.get(*key))
        .collect();
    if differ.is_empty() {
        return None;
    }
    for key in &differ {
        match b.get(*key) {
            Some(value) => o.insert((*key).to_owned(), value.clone()),
            None => o.remove(*key),
        };
    }
    if o == b {
        return Some(File {
            data: base.data.clone(),
            executable: ours.executable,
        });
    }
    let mut data = ours.data.clone();
    for key in differ {
        data = set_value(&data, key, b.get(key)?)?;
    }
    Some(File {
        data,
        executable: ours.executable,
    })
}

/// `text`, a JSON object, with its top-level `key` set to `value` where it
/// is written, nothing else changed. `None` if no spelling of it is that.
fn set_value(text: &[u8], key: &str, value: &Value) -> Option<Vec<u8>> {
    let mut expected = serde_json::from_slice::<Map<String, Value>>(text).ok()?;
    expected.insert(key.to_owned(), value.clone());
    let needle = serde_json::to_string(key).ok()?;
    let token = serde_json::to_string(value).ok()?;
    let space = |at: &mut usize| {
        while text.get(*at).is_some_and(u8::is_ascii_whitespace) {
            *at += 1;
        }
    };
    let mut from = 0;
    while let Some(found) = text[from..]
        .windows(needle.len())
        .position(|w| w == needle.as_bytes())
    {
        let mut at = from + found + needle.len();
        from += found + 1;
        space(&mut at);
        if text.get(at) != Some(&b':') {
            continue;
        }
        at += 1;
        space(&mut at);
        let Some(end) = value_end(text, at) else {
            continue;
        };
        let out = [&text[..at], token.as_bytes(), &text[end..]].concat();
        if serde_json::from_slice::<Map<String, Value>>(&out).ok() == Some(expected.clone()) {
            return Some(out);
        }
    }
    None
}

/// Where a string, number, true, false or null starting at `start` ends.
fn value_end(text: &[u8], start: usize) -> Option<usize> {
    if text.get(start) == Some(&b'"') {
        let mut at = start + 1;
        loop {
            match text.get(at)? {
                b'\\' => at += 2,
                b'"' => return Some(at + 1),
                _ => at += 1,
            }
        }
    }
    let end = text[start..]
        .iter()
        .position(|c| matches!(c, b',' | b'}' | b']') || c.is_ascii_whitespace())
        .map_or(text.len(), |n| start + n);
    (end > start && !matches!(text[start], b'{' | b'[')).then_some(end)
}

/// A manifest both sides changed on the same lines, merged key by key: a
/// key both changed differently clashes; the release's own fields are the
/// new release's. Written out whole, in our order of keys.
fn manifest_keys(base: &File, ours: &File, theirs: &File, sides: Sides) -> Option<File> {
    let (b, o, t) = (object(base)?, object(ours)?, object(theirs)?);
    let executable = if ours.executable == theirs.executable || base.executable == theirs.executable {
        ours.executable
    } else if base.executable == ours.executable {
        theirs.executable
    } else {
        return None;
    };
    let mut merged = o.clone();
    let keys: BTreeSet<&String> = b.keys().chain(o.keys()).chain(t.keys()).collect();
    for key in keys {
        let (bv, ov, tv) = (b.get(key), o.get(key), t.get(key));
        let owned = sides == Sides::Release && RELEASE_OWNED.contains(&key.as_str());
        let value = if owned || ov == tv || ov == bv {
            tv
        } else if tv == bv {
            ov
        } else {
            return None;
        };
        match value {
            Some(value) => merged.insert(key.clone(), value.clone()),
            None => merged.remove(key),
        };
    }
    let data = if merged == t {
        theirs.data.clone()
    } else {
        format!("{}\n", serde_json::to_string_pretty(&merged).ok()?).into_bytes()
    };
    Some(File { data, executable })
}

/// A text merged line by line. Changes that overlap or touch clash unless
/// both sides made the same one.
fn lines(base: &[u8], ours: &[u8], theirs: &[u8]) -> Option<Vec<u8>> {
    fn split(d: &[u8]) -> Vec<&[u8]> {
        d.split_inclusive(|&c| c == b'\n').collect()
    }
    let (b, o, t) = (split(base), split(ours), split(theirs));
    let mut changes: Vec<(Range<usize>, Range<usize>, bool)> = hunks(&b, &o)?
        .into_iter()
        .map(|(x, y)| (x, y, false))
        .chain(hunks(&b, &t)?.into_iter().map(|(x, y)| (x, y, true)))
        .collect();
    changes.sort_by_key(|(x, _, _)| (x.start, x.end));
    let mut out: Vec<&[u8]> = Vec::new();
    let (mut at, mut i) = (0, 0);
    while i < changes.len() {
        let (low, mut high) = (changes[i].0.start, changes[i].0.end);
        let mut j = i + 1;
        while j < changes.len() && changes[j].0.start <= high {
            high = high.max(changes[j].0.end);
            j += 1;
        }
        // Each side's text for base lines low..high.
        let side = |theirs: bool| {
            let lines = if theirs { &t } else { &o };
            let mut region = Vec::new();
            let mut from = low;
            for (x, y, _) in changes[i..j].iter().filter(|c| c.2 == theirs) {
                region.extend_from_slice(&b[from..x.start]);
                region.extend_from_slice(&lines[y.clone()]);
                from = x.end;
            }
            region.extend_from_slice(&b[from..high]);
            region
        };
        let (mine, yours) = (side(false), side(true));
        let region = if yours == b[low..high] || mine == yours {
            mine
        } else if mine == b[low..high] {
            yours
        } else {
            return None;
        };
        out.extend_from_slice(&b[at..low]);
        out.extend(region);
        (at, i) = (high, j);
    }
    out.extend_from_slice(&b[at..]);
    Some(out.concat())
}

/// Where `b` differs from `a`, as (lines of `a`, lines of `b`) pairs in order,
/// by Myers' shortest edit script. `None` past [`MAX_EDITS`].
pub(crate) fn hunks(a: &[&[u8]], b: &[&[u8]]) -> Option<Vec<(Range<usize>, Range<usize>)>> {
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let suf = a[pre..]
        .iter()
        .rev()
        .zip(b[pre..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let (n, m) = (a.len() as isize, b.len() as isize);
    // The furthest x reached on each diagonal k = x - y, one snapshot (of
    // diagonals -d..=d) per number of edits d.
    let off = MAX_EDITS as isize + 1;
    let mut v = vec![0isize; 2 * MAX_EDITS + 3];
    let mut trace = Vec::new();
    let mut edits = None;
    'search: for d in 0..=(n + m).min(MAX_EDITS as isize) {
        for k in (-d..=d).step_by(2) {
            let i = (k + off) as usize;
            let mut x = if k == -d || (k != d && v[i - 1] < v[i + 1]) {
                v[i + 1]
            } else {
                v[i - 1] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                (x, y) = (x + 1, y + 1);
            }
            v[i] = x;
            if x >= n && y >= m {
                trace.push(v[(off - d) as usize..=(off + d) as usize].to_vec());
                edits = Some(d);
                break 'search;
            }
        }
        trace.push(v[(off - d) as usize..=(off + d) as usize].to_vec());
    }
    // Walk back from the end, collecting the runs of equal lines.
    let mut runs = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..=edits?).rev() {
        let k = x - y;
        let prev = |k: isize| trace[d as usize - 1][(k + d - 1) as usize];
        let down = k == -d || (k != d && prev(k - 1) < prev(k + 1));
        let k0 = if down { k + 1 } else { k - 1 };
        let (x0, y0) = (prev(k0), prev(k0) - k0);
        let (sx, sy) = if down { (x0, y0 + 1) } else { (x0 + 1, y0) };
        runs.push((sx, sy, x - sx));
        (x, y) = (x0, y0);
    }
    runs.push((0, 0, x));
    runs.reverse();
    let mut out = Vec::new();
    let (mut ax, mut by) = (0, 0);
    let runs = runs.into_iter().filter(|run| run.2 > 0);
    for (sx, sy, len) in runs.chain([(n, m, 0)]) {
        if sx > ax || sy > by {
            let at = |p: isize| pre + p as usize;
            out.push((at(ax)..at(sx), at(by)..at(sy)));
        }
        (ax, by) = (sx + len, sy + len);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn merged(base: &str, ours: &str, theirs: &str) -> Option<String> {
        lines(base.as_bytes(), ours.as_bytes(), theirs.as_bytes())
            .map(|d| String::from_utf8(d).unwrap())
    }

    #[test]
    fn line_diff_finds_the_changed_lines() {
        fn split(s: &str) -> Vec<&[u8]> {
            s.split_inclusive('\n').map(str::as_bytes).collect()
        }
        let a = split("a\nb\nc\nd\ne\n");
        assert_eq!(hunks(&a, &a), Some(vec![]));
        assert_eq!(
            hunks(&a, &split("a\nB\nc\nd\ne\n")),
            Some(vec![(1..2, 1..2)])
        );
        assert_eq!(
            hunks(&a, &split("x\na\nc\nd\ne\nf\n")),
            Some(vec![(0..0, 0..1), (1..2, 2..2), (5..5, 5..6)])
        );
        assert_eq!(hunks(&[], &split("a\n")), Some(vec![(0..0, 0..1)]));
        assert_eq!(hunks(&a, &[]), Some(vec![(0..5, 0..0)]));
    }

    #[test]
    fn line_diff_rebuilds_the_other_text_and_merges_with_an_unchanged_side() {
        // A small fixed generator: many short texts over a few distinct lines.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let pool: [&[u8]; 4] = [b"a\n", b"b\n", b"c\n", b"d\n"];
        for _ in 0..2_000 {
            let mut text =
                || -> Vec<&[u8]> { (0..next(12)).map(|_| pool[next(4) as usize]).collect() };
            let (a, b) = (text(), text());
            let mut rebuilt: Vec<&[u8]> = Vec::new();
            let mut at = 0;
            for (x, y) in hunks(&a, &b).unwrap() {
                assert!(x.start >= at && (!x.is_empty() || !y.is_empty()));
                rebuilt.extend_from_slice(&a[at..x.start]);
                rebuilt.extend_from_slice(&b[y]);
                at = x.end;
            }
            rebuilt.extend_from_slice(&a[at..]);
            assert_eq!(rebuilt, b, "{a:?} -> {b:?}");
            let (a, b) = (a.concat(), b.concat());
            assert_eq!(lines(&a, &b, &a), Some(b.clone()));
            assert_eq!(lines(&a, &a, &b), Some(b));
        }
    }

    #[test]
    fn lines_merge_apart_and_clash_together() {
        let base = "1\n2\n3\n4\n5\n";
        assert_eq!(
            merged(base, "one\n2\n3\n4\n5\n", "1\n2\n3\n4\nfive\n").as_deref(),
            Some("one\n2\n3\n4\nfive\n")
        );
        assert_eq!(
            merged(base, "0\n1\n2\n3\n4\n5\n", "1\n2\n3\n4\n5\n6\n").as_deref(),
            Some("0\n1\n2\n3\n4\n5\n6\n")
        );
        // The same change on both sides is taken once.
        assert_eq!(
            merged(base, "1\n2\nthree\n4\n5\n", "1\n2\nthree\n4\n5\n").as_deref(),
            Some("1\n2\nthree\n4\n5\n")
        );
        assert_eq!(merged(base, "1\n2\nx\n4\n5\n", "1\n2\ny\n4\n5\n"), None);
        // Changes to neighbouring lines touch, so they clash.
        assert_eq!(merged(base, "1\nx\n3\n4\n5\n", "1\n2\ny\n4\n5\n"), None);
        // A last line without a newline merges like any other.
        assert_eq!(
            merged("a\nb\nc", "A\nb\nc", "a\nb\nC").as_deref(),
            Some("A\nb\nC")
        );
    }

    fn manifests(base: &str, ours: &str, theirs: &str) -> Result<String, Vec<String>> {
        let one = |text: &str| {
            Files::from([(
                MANIFEST.to_owned(),
                File {
                    data: text.into(),
                    executable: false,
                },
            )])
        };
        files(&one(base), &one(ours), &one(theirs), Sides::Release, &Choices::new())
            .map(|merged| String::from_utf8(merged[MANIFEST].data.clone()).unwrap())
            .map_err(|clashes| clashes.into_iter().map(|clash| clash.path).collect())
    }

    /// Hand run 2: a folder whose manifest names another version than the
    /// release it was installed as (a restore, or a fork published at its
    /// own version) made no edit to it: the update's manifest comes in.
    #[test]
    fn a_manifest_differing_only_in_the_releases_own_fields_takes_the_update() {
        let base = "{\n  \"id\": \"clip-notes\",\n  \"version\": \"1.0.2\",\n  \"name\": \"Clip Notes\"\n}\n";
        let ours = base.replace("1.0.2", "1.0.1");
        let theirs = base.replace("1.0.2", "1.0.3");
        assert_eq!(manifests(base, &ours, &theirs).unwrap(), theirs);
        // A fork's lineage is the release's too.
        let forked = base.replace(
            "\"name\"",
            "\"forkedFrom\": \"mara/clip-notes@1.0.2\",\n  \"name\"",
        );
        assert_eq!(manifests(base, &forked, &theirs).unwrap(), theirs);
    }

    #[test]
    fn edits_beside_the_version_are_kept_and_only_real_edits_clash() {
        let base = "{\n  \"id\": \"clip-notes\",\n  \"version\": \"1.0.2\",\n  \"name\": \"Clip Notes\",\n  \"description\": \"Notes.\",\n  \"apiVersion\": 4\n}\n";
        // Another line edited, apart from the version: merged line by line,
        // in the person's own text.
        let ours = base.replace("1.0.2", "1.0.1").replace("Notes.", "My notes.");
        let theirs = base.replace("1.0.2", "1.0.3");
        assert_eq!(
            manifests(base, &ours, &theirs).unwrap(),
            base.replace("1.0.2", "1.0.3").replace("Notes.", "My notes.")
        );
        // The neighbouring line edited on each side: the keys merge.
        let ours = base.replace("Clip Notes", "My Clip Notes");
        let theirs = base.replace("1.0.2", "1.0.3").replace("Notes.", "Their notes.");
        let merged: Value = serde_json::from_str(&manifests(base, &ours, &theirs).unwrap()).unwrap();
        assert_eq!(merged["name"], "My Clip Notes");
        assert_eq!(merged["description"], "Their notes.");
        assert_eq!(merged["version"], "1.0.3");
        // One line each (as written compactly): the keys merge.
        let compact = r#"{"id":"glow","version":"1.1.0","permissions":["network"]}"#;
        let merged = manifests(
            compact,
            r#"{"id":"glow","version":"1.0.0","permissions":[]}"#,
            r#"{"id":"glow","version":"1.2.0","permissions":["network"]}"#,
        )
        .unwrap();
        let merged: Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(merged["version"], "1.2.0");
        assert_eq!(merged["permissions"], serde_json::json!([]));
        // The same field changed differently on each side clashes.
        let ours = base.replace("Notes.", "Mine.");
        let theirs = base.replace("Notes.", "Theirs.");
        assert_eq!(manifests(base, &ours, &theirs), Err(vec![MANIFEST.to_owned()]));
    }

    #[test]
    fn a_value_is_set_where_it_is_written_and_nowhere_else() {
        let text = br#"{ "nested": {"version": "9"}, "version" : "1.0.1", "x": 1 }"#;
        let out = set_value(text, "version", &Value::from("1.0.2")).unwrap();
        assert_eq!(
            out,
            br#"{ "nested": {"version": "9"}, "version" : "1.0.2", "x": 1 }"#
        );
        let escaped = br#"{"version":"1.0\"1"}"#;
        assert_eq!(
            set_value(escaped, "version", &Value::from("2")).unwrap(),
            br#"{"version":"2"}"#
        );
    }

    #[test]
    fn texts_too_far_apart_clash_instead_of_diffing_forever() {
        let a: String = (0..3000).map(|n| format!("a{n}\n")).collect();
        let b: String = (0..3000).map(|n| format!("b{n}\n")).collect();
        assert_eq!(merged("", &a, &b), None);
        // A side that didn't change the file needs no line diff at all.
        let text = |s: &str| File {
            data: s.into(),
            executable: false,
        };
        assert_eq!(file(&text(&a), &text(&b), &text(&a)), Some(text(&b)));
    }
}
