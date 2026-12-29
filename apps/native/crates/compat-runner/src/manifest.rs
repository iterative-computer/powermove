//! The frozen extension manifest contract (`@powermove/registry/manifest`).
use serde_json::{Map, Value, json};

/// The frozen parser's ceiling is 3; 4 is the native surface API.
pub const API_VERSION: u64 = 4;
pub const SOURCE_FILES: usize = 400;
pub const SOURCE_BYTES: usize = 8 * 1024 * 1024;
pub const BUNDLE_BYTES: usize = 16 * 1024 * 1024;
pub const ERROR_CHARS: usize = 4_000;
const NAME_CHARS: usize = 80;
const DESCRIPTION_CHARS: usize = 400;
const LIST_ITEMS: usize = 32;
const FORKED_FROM_CHARS: usize = 160;
const LINKS: usize = 5;
const LINK_CHARS: usize = 200;
const KINDS: [&str; 17] = [
    "panels",
    "inspector",
    "media",
    "commands",
    "keybindings",
    "effects",
    "transitions",
    "layers",
    "themes",
    "palette",
    "menus",
    "status",
    "hooks",
    "toolbar",
    "tools",
    "slots",
    // Its view is a whole-window interface, offered in Settings.
    "window",
];
/// The apiVersion 4 surface API's contributions.
const SURFACE_KINDS: [&str; 4] = ["toolbar", "tools", "slots", "window"];
const PERMISSIONS: [&str; 8] = [
    "network",
    "clipboard",
    "assets",
    "project:write",
    "full-access",
    "filesystem",
    "shell",
    "storage",
];

pub fn extension_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    (2..=64).contains(&bytes.len())
        && matches!(bytes[0], b'a'..=b'z' | b'0'..=b'9')
        && bytes[1..]
            .iter()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
}
fn extension_version(version: &str) -> bool {
    let parts: Vec<_> = version.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| (1..=6).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit()))
}
fn var_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    (2..=64).contains(&bytes.len())
        && bytes[0].is_ascii_uppercase()
        && bytes[1..]
            .iter()
            .all(|b| matches!(b, b'A'..=b'Z' | b'0'..=b'9' | b'_'))
}
pub fn safe_entry(entry: &str) -> bool {
    !entry.contains('\\')
        && !entry.starts_with('/')
        && !entry.contains("..")
        && !entry.contains('\0')
        && [".ts", ".tsx", ".js", ".mjs"]
            .iter()
            .any(|s| entry.ends_with(s))
}
fn link_origin(value: &Value) -> bool {
    let Some(text) = value.as_str().filter(|t| t.len() <= LINK_CHARS) else {
        return false;
    };
    let Ok(url) = url::Url::parse(text) else {
        return false;
    };
    if url.scheme() != "https" || url.origin().ascii_serialization() != text {
        return false;
    }
    let host = url.host_str().unwrap_or_default();
    let labels: Vec<_> = host.split('.').collect();
    let label = |l: &&str| {
        let b = l.as_bytes();
        (1..=63).contains(&b.len())
            && b[0].is_ascii_alphanumeric()
            && b[b.len() - 1].is_ascii_alphanumeric()
            && b.iter()
                .all(|c| matches!(c, b'a'..=b'z' | b'0'..=b'9' | b'-'))
    };
    let last = labels[labels.len() - 1];
    labels.len() > 1
        && labels.iter().all(label)
        && !last.bytes().all(|b| b.is_ascii_digit())
        && !matches!(last, "localhost" | "local")
}
fn utf16(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The normalized manifest, or the frozen parser's error text.
pub fn parse(raw: &Value) -> Result<Value, String> {
    let m = raw.as_object().ok_or("manifest must be an object")?;
    let text = |key: &str, max: usize, required: bool| -> Result<Option<String>, ()> {
        match m.get(key) {
            None | Some(Value::Null) if !required => Ok(None),
            Some(Value::String(v)) if !v.is_empty() && utf16(v) <= max => Ok(Some(v.clone())),
            _ => Err(()),
        }
    };
    let list = |key: &str| -> Result<Option<Vec<String>>, ()> {
        match m.get(key) {
            None => Ok(None),
            Some(Value::Array(v)) if v.len() <= LIST_ITEMS => v
                .iter()
                .map(|x| {
                    x.as_str()
                        .filter(|x| extension_id(x))
                        .map(str::to_owned)
                        .ok_or(())
                })
                .collect::<Result<_, _>>()
                .map(Some),
            _ => Err(()),
        }
    };
    let id = text("id", 64, true)
        .ok()
        .flatten()
        .filter(|id| extension_id(id))
        .ok_or("invalid \"id\" (a-z, 0-9, -; 2–64 chars)")?;
    let name = text("name", NAME_CHARS, true)
        .ok()
        .flatten()
        .filter(|name| !name.trim().is_empty());
    let version = text("version", 20, true)
        .ok()
        .flatten()
        .filter(|version| extension_version(version));
    let invalid_author = m.get("author").is_some_and(|author| {
        !matches!(author.as_str(), Some("powermove" | "user" | "agent"))
    });
    let (name, version) = match (name, version, invalid_author) {
        (Some(name), Some(version), false) => (name, version),
        (name, version, invalid_author) => {
            let issues: Vec<_> = [
                name.is_none().then_some("invalid \"name\""),
                version.is_none().then_some("invalid \"version\" (x.y.z)"),
                invalid_author.then_some("invalid \"author\" (use \"user\", \"agent\" or \"powermove\")"),
            ]
            .into_iter()
            .flatten()
            .collect();
            return Err(issues.join("\n"));
        }
    };
    // A whole number as written (`3`, not `3.0`): Store admission reads it as one.
    let api = m
        .get("apiVersion")
        .and_then(Value::as_u64)
        .filter(|v| *v >= 1)
        .ok_or("invalid \"apiVersion\"")?;
    if api > API_VERSION {
        return Err(format!(
            "apiVersion {api} is newer than this app ({API_VERSION})"
        ));
    }
    if m.get("nativeStyle").is_some_and(|v| !matches!(v.as_str(), Some("full" | "tokens-only" | "none"))) {
        return Err("invalid \"nativeStyle\"".into());
    }
    let description =
        text("description", DESCRIPTION_CHARS, false).map_err(|_| "invalid \"description\"")?;
    let entry = text("entry", 200, false).map_err(|_| "invalid \"entry\"")?;
    // TSX entries are the apiVersion 4 surface API's.
    if entry
        .as_deref()
        .is_some_and(|e| !safe_entry(e) || (api < 4 && e.ends_with(".tsx")))
    {
        return Err("invalid \"entry\" path".into());
    }
    if let Some(contributes) = m.get("contributes") {
        let valid = contributes.as_array().is_some_and(|v| {
            v.iter()
                .all(|c| c.as_str().is_some_and(|c| KINDS.contains(&c)))
        });
        if !valid {
            return Err("invalid \"contributes\"".into());
        }
        let surface = contributes
            .as_array()
            .into_iter()
            .flatten()
            .find_map(|c| c.as_str().filter(|c| SURFACE_KINDS.contains(c)));
        if let Some(surface) = surface.filter(|_| api < 4) {
            return Err(format!(
                "\"contributes\": \"{surface}\" requires apiVersion 4"
            ));
        }
    }
    let replaces = list("replaces").map_err(|_| "invalid \"replaces\"")?;
    let depends = list("dependsOn").map_err(|_| "invalid \"dependsOn\"")?;
    if replaces.iter().chain(&depends).flatten().any(|x| *x == id) {
        return Err("extension cannot reference itself".into());
    }
    let features = list("features").map_err(|_| "invalid \"features\"")?;
    let integrates = list("integrates").map_err(|_| "invalid \"integrates\"")?;
    let forked =
        text("forkedFrom", FORKED_FROM_CHARS, false).map_err(|_| "invalid \"forkedFrom\"")?;
    if let Some(vars) = m.get("vars") {
        if api < 2 {
            return Err("\"vars\" requires apiVersion 2".into());
        }
        let valid = vars.as_array().is_some_and(|v| {
            v.len() <= LIST_ITEMS
                && v.iter().all(|v| {
                    v.as_object().is_some_and(|v| {
                        v.get("key").and_then(Value::as_str).is_some_and(var_key)
                            && v.get("label")
                                .and_then(Value::as_str)
                                .is_some_and(|l| (1..=80).contains(&utf16(l)))
                            && v.get("hint")
                                .is_none_or(|h| h.as_str().is_some_and(|h| utf16(h) <= 200))
                            && v.get("secret").is_none_or(Value::is_boolean)
                            && v.get("required").is_none_or(Value::is_boolean)
                    })
                })
        });
        if !valid {
            return Err("invalid \"vars\"".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for var in vars.as_array().into_iter().flatten() {
            let key = var["key"].as_str().unwrap_or_default();
            if !seen.insert(key) {
                return Err(format!("duplicate var key \"{key}\""));
            }
        }
    }
    if let Some(permissions) = m.get("permissions") {
        if api < 3 {
            return Err("\"permissions\" requires apiVersion 3".into());
        }
        let items = permissions.as_array();
        let valid = items.is_some_and(|v| {
            let unique: std::collections::BTreeSet<_> =
                v.iter().filter_map(Value::as_str).collect();
            v.len() <= 8
                && unique.len() == v.len()
                && unique.iter().all(|p| PERMISSIONS.contains(p))
        });
        if !valid {
            return Err("invalid \"permissions\"".into());
        }
    }
    if let Some(links) = m.get("links") {
        if api < 3 {
            return Err("\"links\" requires apiVersion 3".into());
        }
        let valid = links.as_array().is_some_and(|v| {
            let unique: std::collections::BTreeSet<_> =
                v.iter().filter_map(Value::as_str).collect();
            v.len() <= LINKS && unique.len() == v.len() && v.iter().all(link_origin)
        });
        if !valid {
            return Err("invalid \"links\" (up to 5 origins like \"https://example.com\")".into());
        }
    }
    let mut out = Map::new();
    out.insert("id".into(), json!(id));
    out.insert("name".into(), json!(name));
    out.insert("version".into(), json!(version));
    out.insert("apiVersion".into(), json!(api));
    if let Some(v) = description {
        out.insert("description".into(), json!(v));
    }
    if let Some(v) = entry {
        out.insert("entry".into(), json!(v));
    }
    for key in ["contributes", "vars", "permissions", "links", "author", "nativeStyle"] {
        if let Some(v) = m.get(key) {
            out.insert(key.into(), v.clone());
        }
    }
    if let Some(v) = replaces {
        out.insert("replaces".into(), json!(v));
    }
    if let Some(v) = depends {
        out.insert("dependsOn".into(), json!(v));
    }
    if let Some(v) = forked {
        out.insert("forkedFrom".into(), json!(v));
    }
    for (key, v) in [("features", features), ("integrates", integrates)] {
        if let Some(v) = v {
            let mut unique: Vec<String> = vec![];
            for item in v {
                if !unique.contains(&item) {
                    unique.push(item);
                }
            }
            out.insert(key.into(), json!(unique));
        }
    }
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn base() -> Value {
        json!({"id":"synthetic","name":"Synthetic","version":"1.0.0","apiVersion":1})
    }
    #[test]
    fn native_style_modes_survive_normalization() {
        for mode in ["full", "tokens-only", "none"] {
            let mut value = base(); value["nativeStyle"] = json!(mode);
            assert_eq!(parse(&value).unwrap()["nativeStyle"], mode);
        }
        for mode in [json!("invalid"), json!(false), json!(null)] {
            let mut value = base(); value["nativeStyle"] = mode;
            assert!(parse(&value).is_err());
        }
    }
    #[test]
    fn a_whole_window_interface_is_declared_from_api_version_4() {
        let mut value = base();
        value["contributes"] = json!(["window"]);
        assert_eq!(parse(&value).unwrap_err(), "\"contributes\": \"window\" requires apiVersion 4");
        value["apiVersion"] = json!(4);
        value["entry"] = json!("index.tsx");
        assert_eq!(parse(&value).unwrap()["contributes"], json!(["window"]));
    }
    #[test]
    fn defaults_and_refusals_match_the_frozen_parser() {
        assert_eq!(parse(&base()).unwrap(), base());
        for (key, value, error) in [
            (
                "id",
                json!("Bad"),
                "invalid \"id\" (a-z, 0-9, -; 2–64 chars)",
            ),
            ("version", json!("1.0"), "invalid \"version\" (x.y.z)"),
            (
                "apiVersion",
                json!(9),
                "apiVersion 9 is newer than this app (4)",
            ),
            ("entry", json!("../x.ts"), "invalid \"entry\" path"),
            ("contributes", json!(["nope"]), "invalid \"contributes\""),
            (
                "replaces",
                json!(["synthetic"]),
                "extension cannot reference itself",
            ),
            ("vars", json!([]), "\"vars\" requires apiVersion 2"),
            (
                "permissions",
                json!([]),
                "\"permissions\" requires apiVersion 3",
            ),
        ] {
            let mut raw = base();
            raw[key] = value;
            assert_eq!(parse(&raw).unwrap_err(), error);
        }
    }
    /// The cases the Store's publish check decides too
    /// (packages/registry/test/rules.test.ts reads the same file): the Mac
    /// takes a release when Store admission does and discovery then parses
    /// its manifest, and the Store publishes exactly those.
    #[test]
    fn the_mac_and_the_store_decide_the_shared_cases_alike() {
        use pm_store_host::{
            artifact::{Limits, RegistryRelease, admit_tree, git_tree},
            identity::ExtensionId,
        };
        use std::collections::BTreeMap;
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../../../packages/registry/test/fixtures/store-rules-cases.json"
        ))
        .unwrap();
        for case in fixture["cases"].as_array().unwrap() {
            if case["native"] == "compile" {
                continue;
            }
            let mut text = match case["raw"].as_str() {
                Some(raw) => raw.to_owned(),
                None => {
                    let mut manifest: Map<String, Value> =
                        fixture["base"].as_object().unwrap().clone();
                    for (key, value) in case["manifest"].as_object().into_iter().flatten() {
                        manifest.insert(key.clone(), value.clone());
                    }
                    serde_json::to_string(&manifest).unwrap()
                }
            };
            if let Some(nest) = case["nest"].as_u64() {
                let nest = nest as usize;
                text = format!(
                    "{},\"deep\":{}{}}}",
                    &text[..text.len() - 1],
                    "[".repeat(nest),
                    "]".repeat(nest)
                );
            }
            text.push_str(&" ".repeat(case["pad"].as_u64().unwrap_or(0) as usize));
            let mut manifest = Vec::new();
            if case["bom"] == true {
                manifest.extend([0xef, 0xbb, 0xbf]);
            }
            manifest.extend(text.into_bytes());
            let mut files = BTreeMap::from([
                ("manifest.json".to_owned(), manifest.clone()),
                ("index.ts".to_owned(), b"export default 1\n".to_vec()),
            ]);
            for (path, text) in case["files"].as_object().into_iter().flatten() {
                files.insert(path.clone(), text.as_str().unwrap().as_bytes().to_vec());
            }
            // A tree hash needs paths it can name; a path admission refuses is refused before that.
            let tree_sha = git_tree(&files).unwrap_or_else(|_| "0".repeat(40));
            let record = RegistryRelease {
                release_id: "release".into(),
                extension: ExtensionId::new("rules").unwrap(),
                publisher: "publisher".into(),
                tar_sha256: "0".repeat(64),
                tree_sha,
            };
            let admitted = admit_tree(&record, files, Limits::default());
            assert_ne!(
                admitted.as_ref().err(),
                Some(&pm_store_host::Error::Integrity("tree hash"))
            );
            let parsed = serde_json::from_slice::<Value>(&manifest)
                .map_err(|e| e.to_string())
                .and_then(|raw| parse(&raw));
            let name = case["name"].as_str().unwrap();
            assert_eq!(
                (name, admitted.is_ok() && parsed.is_ok()),
                (name, case["admit"] == true),
                "{admitted:?} {parsed:?}"
            );
        }
    }
    #[test]
    fn link_origins_are_named_https_origins_only() {
        for (origin, ok) in [
            ("https://example.com", true),
            ("https://example.com/", false),
            ("http://example.com", false),
            ("https://localhost", false),
            ("https://1.2.3.4", false),
        ] {
            assert_eq!(link_origin(&json!(origin)), ok, "{origin}");
        }
    }
}
