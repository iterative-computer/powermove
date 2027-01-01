//! Whether an extension's files may run with full access has one answer,
//! `pm_ext_history::origin::Origin::may_run`. These are all the places that
//! start code outside the sandbox or say that something may run there. A new
//! one belongs here only if what it starts was compiled from an `Origin`.
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

const PLACES: &[(&str, &[(&str, usize)])] = &[
    // The realm that runs code with full access, and the panels' own.
    (
        "RealmKind::Compat",
        &[
            ("acceptance/src/runtime/v8.rs", 1),
            ("compat-runner/src/host.rs", 1),
            ("compat-runner/src/host/export.rs", 1),
            ("compat-runner/src/lib.rs", 1),
        ],
    ),
    (
        "shared_builtin_panel_realm(",
        &[
            ("builtins/src/lib.rs", 1),
            ("runtime-v8/src/runtime.rs", 1),
        ],
    ),
    // Its own isolate, with full access too: `runs_freely` stands before it.
    (
        "RealmKind::V4Extension(",
        &[
            ("acceptance/src/runtime/v8.rs", 1),
            ("builtins/src/lib.rs", 2),
            ("runtime-v8/src/confined.rs", 1),
            ("runtime-v8/src/runtime.rs", 2),
        ],
    ),
    (
        "CompatRunner::new(",
        &[
            ("acceptance/src/runtime/native_compat.rs", 1),
            ("app/src/extension_authoring.rs", 2),
            ("compat-runner/src/store_host.rs", 1),
        ],
    ),
    // What puts a compiled extension into one.
    (
        "compile::compile(",
        &[
            // Home and the other screens at startup, before a document has a
            // host: only what runs freely, asked of its own folder.
            ("app/src/builtins/screens.rs", 1),
            ("compat-runner/src/host.rs", 1),
            ("compat-runner/src/lib.rs", 1),
        ],
    ),
    ("install_graph(manifest", &[("compat-runner/src/lib.rs", 2)]),
    (
        ".mount_extension(",
        &[
            ("app/src/extension_authoring.rs", 1),
            ("app/src/extensions.rs", 3),
            ("app/src/mcp_services.rs", 1),
            ("app/src/publish.rs", 1),
        ],
    ),
    ("mountExtension(", &[("builtins/src/lib.rs", 2)]),
    // The answer, and what is written for whoever goes by it.
    (
        "Runs::Freely",
        &[
            ("app/src/builtins/screens.rs", 1),
            ("app/src/extension_authoring.rs", 3),
            ("compat-runner/src/compile.rs", 2),
            ("compat-runner/src/host.rs", 1),
            ("compat-runner/src/lib.rs", 1),
            ("ext-history/src/origin.rs", 3),
        ],
    ),
    (r#""trust":"local""#, &[("compat-runner/src/lib.rs", 1)]),
    (
        r#""confined"]=json!("#,
        &[
            ("compat-runner/src/compile.rs", 1),
            ("compat-runner/src/host.rs", 1),
            // What an undo puts back only where it still holds.
            ("mcp/src/extensions/mod.rs", 1),
        ],
    ),
    // What someone or the server accepted.
    (
        ".trust_copy(",
        &[
            ("cloud-client/src/shared/pull.rs", 1),
            ("cloud-client/src/shared/render.rs", 1),
            ("cloud-client/src/shared/start.rs", 1),
        ],
    ),
    (
        ".keep_trust(",
        &[
            ("cloud-client/src/shared/loads.rs", 1),
            ("ext-history/src/registry.rs", 1),
        ],
    ),
    (
        ".trust(",
        &[
            ("app/src/project_extensions.rs", 1),
            ("compat-runner/src/store_install.rs", 2),
            ("mcp/src/project_extensions.rs", 1),
        ],
    ),
    (
        ".trust_own(",
        &[
            ("app/src/export_coordinator.rs", 1),
            ("mcp/src/automation.rs", 1),
        ],
    ),
    (".allow_full_access(", &[("compat-runner/src/host.rs", 1)]),
];

/// The app's own source files, without its tests.
fn sources() -> Vec<(String, String)> {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_owned();
    let mut folders: Vec<PathBuf> =
        fs::read_dir(&crates).unwrap().map(|entry| entry.unwrap().path().join("src")).collect();
    let mut out = vec![];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten() {
            let path = entry.unwrap().path();
            let name = path.file_stem().unwrap().to_string_lossy().into_owned();
            if name == "tests" || name.ends_with("_tests") {
                continue;
            }
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|x| x == "rs") {
                let name = path.strip_prefix(&crates).unwrap().to_string_lossy().into_owned();
                out.push((name, without_tests(&fs::read_to_string(&path).unwrap())));
            }
        }
    }
    out
}
/// `source` without its test modules and comments.
fn without_tests(source: &str) -> String {
    let (mut out, mut inside, mut test) = (String::new(), false, false);
    for line in source.lines() {
        if inside {
            inside = line != "}";
            continue;
        }
        if test && line.starts_with("mod ") && line.ends_with('{') {
            (inside, test) = (true, false);
            continue;
        }
        test = line == "#[cfg(test)]" || test && line.starts_with("#[");
        if !line.trim_start().starts_with("//") {
            out.extend(line.chars().filter(|c| !c.is_whitespace()));
            out.push('\n');
        }
    }
    out
}

#[test]
fn nothing_starts_an_extension_without_asking_whether_it_may_run() {
    let sources = sources();
    assert!(sources.len() > 200, "the sources moved");
    let mut wrong = vec![];
    for (what, known) in PLACES {
        let mut found = BTreeMap::new();
        for (file, source) in &sources {
            let times = source.matches(what).count();
            if times > 0 {
                found.insert(file.as_str(), times);
            }
        }
        let known: BTreeMap<_, _> = known.iter().copied().collect();
        if found != known {
            wrong.push(format!("`{what}`: {found:?}, not {known:?}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "Somewhere new or gone. Whatever starts an extension takes a graph compiled from its \
         `Origin`, or it runs a guest's code as this person's.\n{}",
        wrong.join("\n")
    );
}
