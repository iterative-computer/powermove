//! Three-way merge of two sides' files against the version they share: whole
//! files by path, text files line by line. Anything both sides changed in
//! ways that can't be combined is a clash, never a guess.
use crate::{File, Files};
use std::{collections::BTreeSet, ops::Range};

/// Two texts further apart than this many changed lines aren't merged line by
/// line (bounds the work and memory of the line diff).
const MAX_EDITS: usize = 2_000;

/// `ours` and `theirs` merged against `base`, or the paths that clash.
pub fn files(
    base: &Files,
    ours: &Files,
    theirs: &Files,
) -> std::result::Result<Files, Vec<String>> {
    let paths: BTreeSet<&String> = base
        .keys()
        .chain(ours.keys())
        .chain(theirs.keys())
        .collect();
    let mut out = Files::new();
    let mut clashes = BTreeSet::new();
    for path in paths {
        let (b, o, t) = (base.get(path), ours.get(path), theirs.get(path));
        let merged = match (b, o, t) {
            _ if o == t || t == b => Some(o.cloned()),
            _ if o == b => Some(t.cloned()),
            // Both changed it. Deleted on one side, or added on both sides
            // differently (nothing to merge against), clashes.
            (Some(b), Some(o), Some(t)) => file(b, o, t).map(Some),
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
    // A file on one side where the other made a folder of the same name.
    for path in out.keys() {
        for (at, _) in path.match_indices('/') {
            if out.contains_key(&path[..at]) {
                clashes.insert(path[..at].to_owned());
                clashes.insert(path.clone());
            }
        }
    }
    // Two names this Mac takes for one (`Note.ts` here, `note.ts` there).
    clashes.extend(crate::case_clashes(out.keys().map(String::as_str)));
    if clashes.is_empty() {
        Ok(out)
    } else {
        Err(clashes.into_iter().collect())
    }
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
fn hunks(a: &[&[u8]], b: &[&[u8]]) -> Option<Vec<(Range<usize>, Range<usize>)>> {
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
