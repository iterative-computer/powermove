//! People work in workspaces: nothing they read calls one a team. The code
//! keeps the word for a workspace that isn't somebody's own.
use regex::Regex;
use std::path::{Path, PathBuf};

/// Where what a person reads in the app is written.
const READ: [&str; 7] = [
    "crates/app/src",
    "crates/shell/src",
    "crates/builtins/src",
    "crates/agents/src",
    "crates/cloud-client/src",
    "crates/transcribe/src",
    "js/v4/panels",
];
/// Files that name another company's plan.
const THEIRS: [&str; 1] = ["crates/agents/src/account.rs"];

/// The texts in a source file that say "team": its strings, and in TSX what
/// stands between tags. Comments, names of things in the code, what `{…}`
/// puts in a text, and Rust's test modules are no such text.
fn said(source: &str, rust: bool) -> Vec<String> {
    let tests = Regex::new(r"#\[cfg\(test\)\]\nmod \w+ \{").unwrap();
    let source = tests.split(source).next().unwrap();
    let tokens = if rust {
        r##"(?s)//[^\n]*|/\*.*?\*/|r#"(.*?)"#|"((?:\\.|[^"\\])*)"|'(?:\\.|[^'\\])'"##
    } else {
        r##"(?s)//[^\n]*|/\*.*?\*/|`((?:\\.|[^`\\])*)`|"((?:\\.|[^"\\\n])*)"|'((?:\\.|[^'\\\n])*)'|>([^<>;=()]*)<"##
    };
    let puts = Regex::new(r"\{[^{}]*\}").unwrap();
    let team = Regex::new(r"(?i)(^|[^\w./-])teams?($|[^\w/-])").unwrap();
    (Regex::new(tokens).unwrap().captures_iter(source))
        .filter_map(|found| found.iter().skip(1).flatten().next())
        .map(|text| puts.replace_all(text.as_str(), "…").into_owned())
        // One small word alone is a name in the code.
        .filter(|text| team.is_match(text) && (text.contains(char::is_whitespace) || text.starts_with('T')))
        .collect()
}
fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().path()) {
        let name = entry.file_name().unwrap().to_string_lossy().into_owned();
        if entry.is_dir() {
            sources(&entry, found);
        } else if !name.contains("test") && [".rs", ".ts", ".tsx"].iter().any(|end| name.ends_with(end)) {
            found.push(entry);
        }
    }
}

#[test]
fn a_person_reads_workspace_and_never_team() {
    let native = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![];
    READ.iter().for_each(|folder| sources(&native.join(folder), &mut files));
    files.retain(|file| THEIRS.iter().all(|theirs| !file.ends_with(theirs)));
    assert!(files.len() > 300, "only {} files were read", files.len());
    let found: Vec<_> = (files.iter())
        .flat_map(|file| {
            let source = std::fs::read_to_string(file).unwrap();
            let name = file.strip_prefix(&native).unwrap().display().to_string();
            (said(&source, name.ends_with(".rs")).into_iter()).map(move |text| format!("{name}: {text}"))
        })
        .collect();
    assert!(found.is_empty(), "say “workspace”, or the workspace’s name:\n{}", found.join("\n"));
}
#[test]
fn the_word_is_found_where_it_is_read_and_nowhere_else() {
    let rust = r##"
        // A team's.
        row("team", '"', "New Team…"); format!("{team} pays"); id("new-team"); path("refs/team/main");
        line("Ask your \
              team.");
        #[cfg(test)]
        mod tests { "the team pays" }"##
        .replace("\n        ", "\n");
    assert_eq!(said(&rust, true).len(), 2);
    let tsx = "/* the team */ const team = { team: 1 }; <p title=\"For teams\">Ask the team</p>; `${team.name} pays`";
    assert_eq!(said(tsx, false), ["For teams", "Ask the team"]);
}
