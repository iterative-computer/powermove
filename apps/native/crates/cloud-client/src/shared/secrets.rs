//! The look for passwords and keys in what a push would send: the source of
//! every extension version going out, as publishing does it, and what
//! extensions and effects keep in the project's layers.
use super::ask::Secret;
use crate::wire::ExtensionId;
use pm_ext_history::Files;
use pm_model::shared_tree;
use pm_services::surfaces::publish_tree::scan_secrets;
use std::collections::BTreeSet;

/// The secrets in one version of an extension. A long random value with a
/// comment that says why it is fine is, as when publishing.
pub fn in_extension(id: &ExtensionId, files: &Files, latest: bool) -> BTreeSet<Secret> {
    (files.iter())
        .filter_map(|(path, file)| Some((path, std::str::from_utf8(&file.data).ok()?)))
        .flat_map(|(path, text)| scan_secrets(path, text))
        .filter(|found| found.waived.is_none())
        .map(|found| Secret {
            extension: Some(id.clone()),
            file: found.path,
            line: found.line,
            kind: found.kind,
            latest,
        })
        .collect()
}
/// The secrets in a version's own files. Only what is plainly one: a project
/// is full of long random values that are ids.
pub fn in_project(files: &shared_tree::Files) -> BTreeSet<Secret> {
    let mut out = BTreeSet::new();
    for (path, bytes) in files {
        if !(path.starts_with("comps/") || path == "project.json") {
            continue;
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            continue;
        };
        // The whole file first: one line, and rarely anything in it.
        let hard = |text: &str| -> Vec<&'static str> {
            (scan_secrets("layer.json", text).into_iter())
                .filter(|found| found.kind != "high_entropy")
                .map(|found| found.kind)
                .collect()
        };
        let kinds = hard(text);
        if kinds.is_empty() {
            continue;
        }
        let name = pm_model::json::parse(text)
            .ok()
            .and_then(|file| Some(file.get("value")?.get("name")?.as_str()?.to_owned()));
        let file = name.map_or_else(|| path.clone(), |name| crate::wire::shown(&name));
        out.extend(kinds.into_iter().map(|kind| Secret {
            extension: None,
            file: file.clone(),
            line: 1,
            kind,
            latest: false,
        }));
    }
    out
}
