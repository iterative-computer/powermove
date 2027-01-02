//! What a person or an agent reads names this computer, not a Mac: a sentence
//! for the Mac in shared code goes through `here!` or `local` (`here` in the
//! panels), or is one of two a `cfg` chooses from.
use pm_environment::words::local;
use std::{fs, path::Path};

/// The words themselves, and files the Mac alone compiles or hears from.
const LEFT: [&str; 5] = [
    "environment/src/words.rs", "v4/src/words.ts", "first-launch/src/secrets.rs", "person/enclave.rs", "shell/src/spotlight.rs",
];
/// Kept and sent as they are; `pm_ext_history::said` shows them.
const STORED: [&str; 2] = ["Edited on this Mac", "Saved on this Mac"];
const WHOSE: [&str; 9] = ["this ", "This ", "your ", "Your ", "their ", "Their ", "every ", "other ", "another "];
const ONLY_THERE: [&str; 6] = ["Keychain", "Touch ID", "in Finder", "in System Settings", "· Return", "Shift-Return"];
const KEYS: [char; 4] = ['⌘', '⌥', '⇧', '⌃'];

fn of_a_mac(text: &str) -> bool {
    let mac = |at: usize| text[at + 3..].trim_start_matches('s').chars().next().is_none_or(|c| !c.is_alphanumeric());
    text.match_indices("Mac").any(|(at, _)| mac(at) && WHOSE.iter().any(|whose| text[..at].ends_with(whose)))
        || ONLY_THERE.iter().any(|name| text.contains(name))
        // A key alone or in brackets is spelled where it is drawn.
        || text.match_indices(KEYS).any(|(at, _)| at > 0 && !text[..at].ends_with(|c| c == '(' || KEYS.contains(&c)))
}
/// What stands between quotes in a line, before a comment.
fn said(line: &str) -> Vec<String> {
    let (mut out, mut open) = (vec![], None::<(char, String)>);
    let mut rest = line.chars().peekable();
    while let Some(c) = rest.next() {
        match &mut open {
            Some((_, text)) if c == '\\' => text.extend(rest.next()),
            Some((quote, _)) if c == *quote => out.extend(open.take().map(|(_, text)| text)),
            Some((_, text)) => text.push(c),
            None if c == '/' && rest.peek() == Some(&'/') => break,
            None if matches!(c, '"' | '`') => open = Some((c, String::new())),
            None => {}
        }
    }
    // One that goes on in the next line.
    out.extend(open.map(|(_, text)| text));
    out
}
fn look(file: &Path, name: &str, found: &mut Vec<String>) {
    let source = fs::read_to_string(file).unwrap();
    let lines: Vec<&str> = source.lines().collect();
    let indent = |line: &str| line.len() - line.trim_start().len();
    // An item one system alone compiles, up to the line that closes it.
    let mut skipped: Option<usize> = None;
    for (n, line) in lines.iter().enumerate() {
        let text = line.trim();
        if let Some(depth) = skipped {
            if indent(line) == depth && !text.starts_with(['#', '/']) && text.ends_with(['}', ';', ',']) {
                skipped = None;
            }
            continue;
        }
        if text.starts_with("#[cfg(") && ["test", "target_os", "debug_assertions"].iter().any(|why| text.contains(why)) {
            skipped = Some(indent(line));
            continue;
        }
        if text.starts_with("#![cfg(") {
            return;
        }
        if text.starts_with(['/', '*', '#']) {
            continue;
        }
        let near = lines[n.saturating_sub(4)..=n].join("\n");
        let chosen = ["here!(", "here(", "local(", "target_os"].iter().any(|how| near.contains(how));
        // Nobody is asked for one password or another where the Mac names one.
        let passwords = |text: &str| text.replace("password keyring", "").matches("password").count();
        if said(text).iter().any(|text| passwords(&local(text)) > passwords(text).max(1)) {
            found.push(format!("{name}:{}: {}", n + 1, local(text)));
        }
        if !chosen && said(text).iter().any(|text| !STORED.contains(&text.as_str()) && of_a_mac(text)) {
            found.push(format!("{name}:{}: {text}", n + 1));
        }
    }
}
fn walk(folder: &Path, found: &mut Vec<String>) {
    for entry in fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        let name = path.to_string_lossy().replace('\\', "/");
        let of = |what: &str| path.file_name().unwrap().to_string_lossy().split(['.', '_', '-']).any(|part| part == what);
        if ["mac", "test", "tests", "fake", "fixtures", "bench", "probes", "eval", "node_modules"].iter().any(|what| of(what))
            || LEFT.iter().any(|left| name.ends_with(left))
        {
            continue;
        }
        if path.is_dir() {
            walk(&path, found);
        } else if name.ends_with(".rs") || name.ends_with(".ts") || name.ends_with(".tsx") {
            look(&path, &name, found);
        }
    }
}
#[test]
fn a_sentence_for_the_mac_is_said_for_every_system() {
    let native = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut found = vec![];
    for krate in fs::read_dir(native.join("crates")).unwrap().flatten() {
        let source = krate.path().join("src");
        if source.is_dir() {
            walk(&source, &mut found);
        }
    }
    for part in ["src", "panels", "app"] {
        walk(&native.join("js/v4").join(part), &mut found);
    }
    assert!(found.is_empty(), "say these with `here!` of pm-environment (`here` in a panel):\n{}", found.join("\n"));
}
