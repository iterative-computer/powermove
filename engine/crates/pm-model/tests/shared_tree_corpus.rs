//! Every project of the local corpus, split and joined. `PM_SHARED_TREE_CORPUS`
//! names other files or folders, separated by `:`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use pm_model::asset_order;
use pm_model::canonical::{canonical_project, project_of};
use pm_model::container::{ReadOptions, read_container};
use pm_model::json::Value;
use pm_model::parallel;
use pm_model::shared_tree::{join, split};

fn find(path: &Path, out: &mut Vec<PathBuf>) {
    if path.is_dir() {
        for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
            find(&entry.path(), out);
        }
    } else if path.extension().is_some_and(|e| e == "pmv")
        || path
            .file_name()
            .is_some_and(|n| n == "project.json" || n == "document.json")
    {
        out.push(path.to_owned());
    }
}

fn corpus() -> Vec<PathBuf> {
    let mut out = Vec::new();
    match std::env::var_os("PM_SHARED_TREE_CORPUS") {
        Some(paths) => std::env::split_paths(&paths).for_each(|p| find(&p, &mut out)),
        None => {
            let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
            let base = home.join("Library/Application Support/Powermove Engine Corpus");
            find(&base, &mut out);
        }
    }
    out.sort();
    out
}

/// What is wrong with one project's tree.
fn check(path: &Path) -> Result<String, String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let container = read_container(
        &file,
        ReadOptions {
            verify_media: false,
        },
    )
    .map_err(|e| e.to_string())?;
    let mut project = project_of(&container.document).clone();
    if project.get("layers").is_none() && project.get("comps").is_none() {
        return Ok("not a project".into());
    }
    asset_order::adopt(&mut project, container.asset_order);
    let whole = canonical_project(project);
    let start = Instant::now();
    let tree = split(&whole).map_err(|e| e.to_string())?;
    let took = start.elapsed();
    if !tree.unknown.is_empty() {
        return Err(format!("unknown fields {:?}", tree.unknown));
    }
    let start = Instant::now();
    let joined = join(&tree.files, &tree.local).map_err(|e| e.to_string())?;
    let back = start.elapsed();
    if !joined.identical(&whole) {
        return Err("it doesn't come back whole".into());
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let mut private: Vec<String> = [
        home.as_str(),
        "nativeCaptionArchive",
        "HistoryArchive",
        "nativeMemoryArchive",
        "nativeLegacyMediaArchive",
        "\"operations\"",
    ]
    .map(str::to_owned)
    .into();
    private.extend(
        ["memory", "notes"]
            .iter()
            .filter_map(|key| whole.get(key)?.as_str())
            .filter(|text| text.len() > 12)
            .map(|text| text[..text.floor_char_boundary(60)].replace('\n', "\\n")),
    );
    for (name, bytes) in &tree.files {
        let text = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
        if let Some(found) = private.iter().find(|p| text.contains(p.as_str())) {
            return Err(format!("{name} holds {found:?}"));
        }
    }
    let comps = whole.get("comps").and_then(Value::as_object);
    for id in comps.into_iter().flat_map(|c| c.keys()).take(3) {
        let mut other = whole.clone();
        let root = other.as_object_mut().ok_or("not an object")?;
        root.insert("compId", Value::String(id.clone()));
        if split(&other).map_err(|e| e.to_string())?.files != tree.files {
            return Err(format!("opening {id} changes the tree"));
        }
    }
    let bytes: usize = tree.files.values().map(Vec::len).sum();
    Ok(format!(
        "{} files, {bytes} bytes, split {took:?}, join {back:?}",
        tree.files.len()
    ))
}

#[test]
fn every_corpus_project_comes_back_whole_and_leaks_nothing() {
    let files = corpus();
    if files.is_empty() {
        eprintln!("SKIP: no local corpus");
        return;
    }
    // Large projects one at a time: a split already uses every core.
    let large = |p: &PathBuf| p.metadata().is_ok_and(|m| m.len() > 8 << 20);
    let (large, small): (Vec<_>, Vec<_>) = files.iter().partition(|p| large(p));
    let mut results = parallel::map(small.len(), |i| (small[i], check(small[i])));
    results.extend(large.iter().map(|p| (*p, check(p))));
    let mut failures = Vec::new();
    for (path, result) in results {
        match result {
            Ok(summary) if large.contains(&path) => println!("{}: {summary}", path.display()),
            Ok(_) => {}
            Err(why) => failures.push(format!("{}: {why}", path.display())),
        }
    }
    println!("{} projects", files.len());
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
