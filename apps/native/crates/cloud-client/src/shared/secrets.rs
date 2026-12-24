//! The look for passwords and keys in all a push would send: every file of
//! every extension version going out, as publishing does it, of the project
//! itself, and of what it is made of.
use super::{Shared, ask::Secret, media::{Named, Places}};
use crate::{Result, transfer::keys_in_source, wire::{ExtensionId, Sha256}};
use pm_ext_history::Files;
use pm_model::shared_tree;
use pm_services::surfaces::publish_tree::{keys_in, scan_file};
use std::{collections::{BTreeMap, BTreeSet}, sync::Mutex};

/// `name` as it can be shown: one that is a key itself is called `other`.
fn named(name: &str, other: &str) -> String {
    if keys_in(name).is_empty() { crate::wire::shown(name) } else { other.into() }
}
/// The secrets in one version of an extension. A long random value with a
/// comment that says why it is fine is, as when publishing.
pub fn in_extension(id: &ExtensionId, files: &Files, latest: bool) -> BTreeSet<Secret> {
    (files.iter())
        .flat_map(|(path, file)| scan_file(path, &file.data))
        .filter(|found| found.waived.is_none())
        .map(|found| Secret {
            extension: Some(id.clone()),
            file: named(&found.path, "A file’s name"),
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
    for (path, data) in files {
        let mut kinds = keys_in(data);
        kinds.extend(keys_in(path));
        if kinds.is_empty() {
            continue;
        }
        let name = || {
            let file = pm_model::json::parse_bytes(data).ok()?;
            Some(file.get("value")?.get("name")?.as_str()?.to_owned())
        };
        let file = match path.split('/').next().unwrap_or(path) {
            "comments" => "A comment".into(),
            "assets" => name().map_or("A file".into(), |name| named(&name, "A file’s name")),
            "comps" => name().map_or("A layer".into(), |name| named(&name, "A layer’s name")),
            "project.json" => named(&name().unwrap_or_default(), "The project’s name"),
            _ => "The project".into(),
        };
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
impl Shared<'_> {
    /// The secrets in footage, fonts and what comments have with them. Each
    /// is read whole once, however often it is asked about.
    pub(super) fn secrets_in_files<'f>(
        &self,
        files: impl Iterator<Item = (&'f Sha256, &'f Named)>,
        latest: &BTreeSet<Sha256>,
    ) -> Result<BTreeSet<Secret>> {
        static READ: Mutex<BTreeMap<Sha256, Vec<&'static str>>> = Mutex::new(BTreeMap::new());
        let read = || READ.lock().unwrap_or_else(|e| e.into_inner());
        let open = self.mac.open().map_err(crate::Error::Here)?;
        let places = Places::look(self.profile, &self.history, &open.project)?;
        let mut out = BTreeSet::new();
        for (sha256, file) in files {
            let known = read().get(sha256).cloned();
            // One that isn't here any more is the sending's to say.
            let kinds = match (known, places.find(sha256)) {
                (Some(kinds), _) => kinds,
                (None, Some((source, size))) => {
                    let Some(kinds) = keys_in_source(&source, size, self.transfer)? else {
                        continue;
                    };
                    read().insert(sha256.clone(), kinds.clone());
                    kinds
                }
                (None, None) => continue,
            };
            out.extend(kinds.into_iter().map(|kind| Secret {
                extension: None,
                file: named(&file.name, "A file"),
                line: 0,
                kind,
                latest: latest.contains(sha256),
            }));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_ext_history::File;

    /// Keys as long as real ones, made here so that no file has one.
    fn key() -> String {
        format!("sk-ant-{}", "Ab3".repeat(12))
    }
    fn found(path: &str, data: &[u8]) -> Vec<(String, &'static str)> {
        let file = File { data: data.to_vec(), executable: false };
        let id = ExtensionId::new("glow").unwrap();
        let secrets = in_extension(&id, &[(path.to_owned(), file)].into(), true);
        secrets.into_iter().map(|secret| (secret.file, secret.kind)).collect()
    }

    #[test]
    fn a_key_is_found_in_every_file_of_an_extension() {
        let line = format!("const key = '{}'\n", key());
        let latin = [b"// caf\xe9\n", line.as_bytes()].concat();
        let picture = [b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR", line.as_bytes(), &[0, 7, 255]].concat();
        let wide: Vec<u8> = line.encode_utf16().flat_map(u16::to_le_bytes).collect();
        for path in ["a.jsx", "a.cjs", "run.sh", "a.py", "a.pem", ".npmrc", "a.svg", "LICENSE", "a.png"] {
            for data in [line.as_bytes(), &latin, &picture, &wide] {
                assert_eq!(found(path, data), [(path.to_owned(), "anthropic_key")]);
            }
        }
        let pem = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3Bl\n";
        assert_eq!(found("id.pem", pem.as_bytes())[0].1, "pem_private_key");
        // Without quotes, as such files have them.
        let token = format!("//registry.npmjs.org/:_authToken={}-12", "0a1b".repeat(6));
        assert_eq!(found(".npmrc", token.as_bytes())[0].1, "setting");
        assert_eq!(found(".npmrc", b"registry=https://registry.npmjs.org/\n//x/:_authToken=${NPM_TOKEN}"), []);
        // One in a file's name isn't shown again.
        let [(name, _)] = &found(&format!("{}.png", key()), b"x")[..] else { panic!() };
        assert!(!name.contains(&key()));
    }

    #[test]
    fn a_key_is_found_wherever_a_project_keeps_one() {
        let project = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut project = serde_json::json!({
                "id": "p", "name": "Film", "compId": "main", "assets": {
                    "clip": { "id": "clip", "name": "clip.mov", "kind": "video", "size": 9 },
                }, "comments": [{ "id": "c1", "t": 1, "messages": [{ "id": "m1", "text": "Slower here" }] }],
                "comps": { "main": { "id": "main", "name": "Main", "layers": [] } },
            });
            change(&mut project);
            let project = pm_model::json::parse(&project.to_string()).unwrap();
            in_project(&shared_tree::split(&project).unwrap().files)
        };
        assert!(project(&|_| {}).is_empty());
        let in_name = project(&|p| p["assets"]["clip"]["name"] = key().into());
        let in_comment = project(&|p| p["comments"][0]["messages"][0]["text"] = format!("use {}", key()).into());
        for secrets in [in_name, in_comment] {
            let secrets = Vec::from_iter(secrets);
            let [secret] = &secrets[..] else { panic!("{secrets:?}") };
            assert_eq!(secret.kind, "anthropic_key");
            assert!(!secret.file.contains(&key()), "{}", secret.file);
        }
    }
}
