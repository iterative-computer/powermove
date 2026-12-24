//! What one version of an extension changed in another, to read.
use crate::{Files, merge};

/// Unchanged lines shown around each change.
const AROUND: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Same(String),
    Out(String),
    In(String),
    /// Unchanged lines left out here.
    Skipped,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changed {
    pub path: String,
    /// `None` for what isn't text, or is another text altogether.
    pub lines: Option<Vec<Line>>,
}

/// Each file that differs, by path.
pub fn changes(old: &Files, new: &Files) -> Vec<Changed> {
    let mut paths: Vec<_> = old.keys().chain(new.keys()).collect();
    paths.sort_unstable();
    paths.dedup();
    let differs = |path: &&String| old.get(*path) != new.get(*path);
    (paths.into_iter().filter(differs))
        .map(|path| {
            let text = |files: &Files| match files.get(path) {
                Some(file) => String::from_utf8(file.data.clone()).ok(),
                None => Some(String::new()),
            };
            let lines = text(old).zip(text(new)).and_then(|(old, new)| lines(&old, &new));
            Changed {
                path: path.clone(),
                lines,
            }
        })
        .collect()
}
fn lines(old: &str, new: &str) -> Option<Vec<Line>> {
    let split = |text: &str| -> Vec<String> { text.lines().map(str::to_owned).collect() };
    let (old, new) = (split(old), split(new));
    let bytes = |lines: &[String]| lines.iter().map(|l| l.as_bytes().to_vec()).collect::<Vec<_>>();
    let (a, b) = (bytes(&old), bytes(&new));
    let (a, b): (Vec<&[u8]>, Vec<&[u8]>) =
        (a.iter().map(Vec::as_slice).collect(), b.iter().map(Vec::as_slice).collect());
    let hunks = merge::hunks(&a, &b)?;
    let mut out = vec![];
    let same = |out: &mut Vec<Line>, from: usize, to: usize| {
        out.extend(old[from..to].iter().cloned().map(Line::Same));
    };
    let mut at = 0;
    for (index, (gone, come)) in hunks.iter().enumerate() {
        // What stands between this change and the one before it.
        let before = gone.start.saturating_sub(AROUND).max(at);
        let after = if index == 0 { at } else { (at + AROUND).min(before) };
        same(&mut out, at, after);
        if before > after {
            out.push(Line::Skipped);
        }
        same(&mut out, before, gone.start);
        out.extend(old[gone.clone()].iter().cloned().map(Line::Out));
        out.extend(new[come.clone()].iter().cloned().map(Line::In));
        at = gone.end;
    }
    let end = (at + AROUND).min(old.len());
    same(&mut out, at, end);
    if end < old.len() {
        out.push(Line::Skipped);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::File;

    fn files(of: &[(&str, &[u8])]) -> Files {
        let file = |data: &[u8]| File { data: data.to_vec(), executable: false };
        of.iter().map(|(path, data)| ((*path).to_owned(), file(data))).collect()
    }
    fn read(lines: &[Line]) -> String {
        let line = |l: &Line| match l {
            Line::Same(s) => format!(" {s}"),
            Line::Out(s) => format!("-{s}"),
            Line::In(s) => format!("+{s}"),
            Line::Skipped => "…".into(),
        };
        lines.iter().map(line).collect::<Vec<_>>().join("\n")
    }
    #[test]
    fn a_change_reads_with_a_few_lines_around_it() {
        let old: String = (1..=20).map(|n| format!("{n}\n")).collect();
        let new = old.replace("\n2\n", "\ntwo\n").replace("\n12\n", "\n12\nmore\n");
        let made = changes(&files(&[("a", old.as_bytes()), ("same", b"x")]), &files(&[("a", new.as_bytes()), ("same", b"x")]));
        assert_eq!(made.len(), 1);
        assert_eq!(
            read(made[0].lines.as_ref().unwrap()),
            " 1\n-2\n+two\n 3\n 4\n 5\n…\n 10\n 11\n 12\n+more\n 13\n 14\n 15\n…"
        );
    }
    #[test]
    fn changes_near_each_other_leave_nothing_out_or_twice() {
        let old: String = (1..=9).map(|n| format!("{n}\n")).collect();
        let new = old.replace("2\n", "two\n").replace("6\n", "six\n");
        let made = changes(&files(&[("a", old.as_bytes())]), &files(&[("a", new.as_bytes())]));
        assert_eq!(read(made[0].lines.as_ref().unwrap()), " 1\n-2\n+two\n 3\n 4\n 5\n-6\n+six\n 7\n 8\n 9");
    }
    #[test]
    fn a_new_file_is_all_new_and_a_picture_has_no_lines() {
        let made = changes(&files(&[("b.png", &[0xff, 0])]), &files(&[("a", b"one\ntwo"), ("b.png", &[0xff, 1])]));
        assert_eq!(read(made[0].lines.as_ref().unwrap()), "+one\n+two");
        assert_eq!((made[1].path.as_str(), &made[1].lines), ("b.png", &None));
    }
}
