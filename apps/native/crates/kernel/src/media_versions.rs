//! Immutable original ownership. The saved manifest grants only bounded reads
//! inside the attached native archive, or already verified embedded media.
use crate::{
    media_archive::Original,
    project_files::Finds,
    project_io::{MediaEntry, MediaSource, MediaTable},
};
use pm_model::shared_tree::descriptor;
use pm_model::{Map, Node, NodeKind, Value};
use std::collections::HashSet;
use std::sync::Arc;

pub const FIELD: &str = "nativeMediaVersions";
#[derive(Clone, Debug)]
pub struct MediaBinding {
    pub asset: String,
    /// The complete asset descriptor observed before the worker started.
    pub expected: Option<Value>,
    pub original: Original,
    /// Retain an existing readable original before replacement. A missing
    /// original may only be absent here when the actor has no read capability.
    pub previous: Option<Original>,
}
#[derive(Clone, Debug)]
pub struct MediaAdmission {
    pub expected_revision: u64,
    pub project: Value,
    pub label: String,
    pub bindings: Vec<MediaBinding>,
    /// Applied in the same transaction, so one Undo also removes the layers
    /// placing what was admitted.
    pub place: Vec<crate::Command>,
}
pub(crate) struct Plan {
    pub manifest: Value,
    pub entries: Vec<MediaEntry>,
}

fn invalid(message: &str) -> String {
    message.into()
}
fn record(original: &Original) -> Value {
    let mut m = Map::new();
    m.insert("sha256", Value::from(original.hash()));
    m.insert("length", Value::Number(original.length() as f64));
    m.insert("mime", Value::from(original.mime()));
    Value::Object(m)
}
fn manifest(root: &Node) -> Result<Value, String> {
    match root.get(FIELD) {
        None => {
            let mut m = Map::new();
            m.insert("version", Value::Number(1.));
            m.insert("originals", Value::Object(Map::new()));
            m.insert("baselines", Value::Object(Map::new()));
            m.insert("owners", Value::Object(Map::new()));
            Ok(Value::Object(m))
        }
        Some(value) => {
            let value = value.to_value();
            if value.get("version").and_then(Value::as_f64) != Some(1.)
                || value.get("originals").and_then(Value::as_object).is_none()
                || value.get("baselines").and_then(Value::as_object).is_none()
            {
                return Err(invalid(
                    "Retained original metadata is invalid or newer than this build",
                ));
            }
            for (id, entry) in value.get("originals").unwrap().as_object().unwrap().iter() {
                validate_record(id.as_str().ok_or("Invalid retained original ID")?, entry)?;
            }
            Ok(value)
        }
    }
}
fn validate_record(id: &str, record: &Value) -> Result<(), String> {
    if id.is_empty()
        || id.contains(['/', '\\', '\0'])
        || record
            .get("sha256")
            .and_then(Value::as_str)
            .is_none_or(|h| !crate::media_archive::valid_hash(h))
        || record
            .get("length")
            .and_then(Value::as_f64)
            .is_none_or(|n| {
                !n.is_finite() || n < 0. || n.fract() != 0. || n > 9_007_199_254_740_991.
            })
        || record.get("mime").and_then(Value::as_str).is_none()
    {
        return Err(invalid("Invalid retained original record"));
    }
    Ok(())
}
/// The versions of `root`'s media with those of `theirs`, whose word counts
/// where both name one. `None` when `theirs` names none.
pub(crate) fn joined(root: &Node, theirs: &Value) -> Result<Option<Value>, String> {
    let Some(new) = theirs.get(FIELD) else {
        return Ok(None);
    };
    let mut both = manifest(root)?;
    let assets = [root.get("assets").map(Node::to_value), theirs.get("assets").cloned()];
    for (id, record) in new.get("originals").and_then(Value::as_object).into_iter().flatten() {
        let id = id.as_str().ok_or("Invalid retained original ID")?;
        validate_record(id, record)?;
        if assets.iter().flatten().any(|assets| assets.get(id).is_some()) {
            return Err(invalid(
                "A retained original ID conflicts with a project asset",
            ));
        }
    }
    let members = both.as_object_mut().expect("a manifest");
    for part in ["originals", "baselines", "owners"] {
        let Some(new) = new.get(part).and_then(Value::as_object) else {
            continue;
        };
        if members.get(part).and_then(Value::as_object).is_none() {
            members.insert(part, Value::Object(Map::new()));
        }
        let here = members.get_mut(part).and_then(Value::as_object_mut).expect("an object");
        for (id, value) in new {
            here.insert(id.clone(), value.clone());
        }
    }
    Ok(Some(both))
}
fn same_record(entry: &Value, original: &Original) -> bool {
    entry.get("sha256").and_then(Value::as_str) == Some(original.hash())
        && entry.get("length").and_then(Value::as_f64) == Some(original.length() as f64)
        && entry.get("mime").and_then(Value::as_str) == Some(original.mime())
}
fn same_capability(a: &MediaEntry, b: &MediaEntry) -> bool {
    if a.id != b.id || a.media_type != b.media_type || a.revision != b.revision {
        return false;
    }
    match (&a.source, &b.source) {
        (MediaSource::Memory(a), MediaSource::Memory(b)) => std::sync::Arc::ptr_eq(a, b) || a == b,
        (
            MediaSource::File {
                path: a,
                length: al,
                sha256: ah,
            },
            MediaSource::File {
                path: b,
                length: bl,
                sha256: bh,
            },
        ) => a == b && al == bl && ah == bh,
        (
            MediaSource::Embedded {
                file: a,
                offset: ao,
                length: al,
                sha256: ah,
            },
            MediaSource::Embedded {
                file: b,
                offset: bo,
                length: bl,
                sha256: bh,
            },
        ) => a == b && ao == bo && al == bl && ah == bh,
        _ => false,
    }
}
fn add_record(
    manifest: &mut Value,
    id: &str,
    original: &Original,
    media: &MediaTable,
    entries: &mut Vec<MediaEntry>,
) -> Result<(), String> {
    let originals = manifest
        .as_object_mut()
        .unwrap()
        .get_mut("originals")
        .unwrap()
        .as_object_mut()
        .unwrap();
    if let Some(existing) = originals.get(id) {
        if !same_record(existing, original) {
            return Err(invalid(
                "A retained original ID already belongs to different bytes",
            ));
        }
    } else {
        if media.get(id).is_some() {
            return Err(invalid(
                "A project media ID already owns the retained original ID",
            ));
        }
        originals.insert(id, record(original));
    }
    entries.push(original.entry(id));
    Ok(())
}
pub(crate) fn plan(
    root: &Node,
    next: &Node,
    media: &MediaTable,
    bindings: &[MediaBinding],
) -> Result<Plan, String> {
    if bindings.is_empty() {
        return Err(invalid("Media admission needs completed original receipts"));
    }
    let mut manifest = manifest(root)?;
    for (id, _) in manifest
        .get("originals")
        .unwrap()
        .as_object()
        .unwrap()
        .iter()
    {
        if root
            .get("assets")
            .and_then(object)
            .is_some_and(|a| a.contains_key(id))
            || next
                .get("assets")
                .and_then(object)
                .is_some_and(|a| a.contains_key(id))
        {
            return Err(invalid(
                "A retained original ID conflicts with a project asset",
            ));
        }
    }
    for binding in bindings {
        if root
            .get("assets")
            .and_then(|a| a.get(binding.original.version()))
            .is_some()
            || next
                .get("assets")
                .and_then(|a| a.get(binding.original.version()))
                .is_some()
        {
            return Err(invalid(
                "A retained original ID conflicts with a project asset",
            ));
        }
    }
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    for binding in bindings {
        if binding.asset.is_empty() || !seen.insert(&binding.asset) {
            return Err(invalid("Media admission has duplicate or empty asset IDs"));
        }
        let before = root
            .get("assets")
            .and_then(|a| a.get(&binding.asset))
            .map(Node::to_value);
        if !match (&before, &binding.expected) {
            (Some(a), Some(b)) => a.identical(b),
            (None, None) => true,
            _ => false,
        } {
            return Err(invalid(
                "The media changed while its original was being retained",
            ));
        }
        let after = next
            .get("assets")
            .and_then(|a| a.get(&binding.asset))
            .ok_or("The imported asset is missing")?;
        if after.get("playbackProxy").and_then(crate::model::bool_of) == Some(true)
            || after
                .get("playbackProxyVersion")
                .and_then(crate::model::number_of)
                .is_some_and(|n| n != 0.)
        {
            return Err(invalid(
                "An original receipt cannot be admitted as a proxy fallback",
            ));
        }
        if after.get("originalVersion").and_then(crate::model::str_of)
            != Some(binding.original.version())
        {
            return Err(invalid(
                "The imported asset does not select its retained original",
            ));
        }
        if let Some(before) = before {
            let prior = match (&binding.previous, media.get(&binding.asset)) {
                (Some(prior), Some(current)) if matches_prior(prior, current) => Some(prior),
                (None, None) => None,
                _ => {
                    return Err(invalid(
                        "The prior original was not retained from the current read capability",
                    ));
                }
            };
            let version = before.get("originalVersion").and_then(Value::as_str);
            if let Some(version) = version {
                let existing = manifest
                    .get("originals")
                    .unwrap()
                    .get(version)
                    .ok_or("The selected original is absent from its ownership manifest")?;
                if let Some(prior) = prior {
                    if !same_record(existing, prior) {
                        return Err(invalid("The selected original changed before replacement"));
                    }
                    entries.push(prior.entry(version));
                }
            } else {
                let mut baseline = Map::new();
                baseline.insert("descriptor", descriptor(&before));
                if let Some(prior) = prior {
                    add_record(&mut manifest, prior.version(), prior, media, &mut entries)?;
                    baseline.insert("original", Value::from(prior.version()));
                } else {
                    baseline.insert("unavailable", Value::Bool(true));
                }
                let baselines = manifest
                    .as_object_mut()
                    .unwrap()
                    .get_mut("baselines")
                    .unwrap()
                    .as_object_mut()
                    .unwrap();
                if let Some(existing) = baselines.get(&binding.asset) {
                    if !existing
                        .get("descriptor")
                        .is_some_and(|d| d.identical(&descriptor(&before)))
                    {
                        return Err(invalid(
                            "A different legacy original already owns this asset baseline",
                        ));
                    }
                    // Preserve its existing immutable identity and unknown data.
                } else {
                    baselines.insert(binding.asset.as_str(), Value::Object(baseline));
                }
            }
        } else if binding.previous.is_some() {
            return Err(invalid("A new asset cannot supply a prior original"));
        }
        add_record(
            &mut manifest,
            binding.original.version(),
            &binding.original,
            media,
            &mut entries,
        )?;
        entries.push(binding.original.entry(&binding.asset));
    }
    let m = manifest.as_object_mut().unwrap();
    if !m.contains_key("owners") {
        m.insert("owners", Value::Object(Map::new()));
    }
    let owners = m
        .get_mut("owners")
        .unwrap()
        .as_object_mut()
        .ok_or("Invalid retained original owner table")?;
    for binding in bindings {
        if !owners.contains_key(&binding.asset) {
            owners.insert(binding.asset.as_str(), Value::Array(vec![]));
        }
        let versions = owners
            .get_mut(&binding.asset)
            .unwrap()
            .as_array_mut()
            .ok_or("Invalid retained original owner record")?;
        let previous = root
            .get("assets")
            .and_then(|a| a.get(&binding.asset))
            .and_then(|a| a.get("originalVersion"))
            .and_then(crate::model::str_of)
            .or_else(|| binding.previous.as_ref().map(Original::version));
        for version in std::iter::once(binding.original.version()).chain(previous) {
            if !versions.iter().any(|v| v.as_str() == Some(version)) {
                versions.push(Value::from(version));
            }
        }
    }
    Ok(Plan { manifest, entries })
}

/// A document's last [`retarget`] that changed nothing: the manifest and the
/// assets it read and the media table it left. A revision that still holds
/// the same three (every step of a drag publishes one) has nothing to
/// re-select.
#[derive(Default)]
pub(crate) struct Retargeted(Option<(Option<Node>, Option<Node>, MediaTable)>);

impl Retargeted {
    /// [`retarget`], unless its answer for this manifest, these assets and
    /// these media entries is known to be no change.
    pub(crate) fn retarget(&mut self, root: &Node, media: &mut MediaTable) {
        let (manifest, assets) = (root.get(FIELD), root.get("assets"));
        if let Some((m, a, table)) = &self.0
            && shared(m.as_ref(), manifest)
            && shared(a.as_ref(), assets)
            && table.shares_entries_with(media)
        {
            return;
        }
        let before = media.clone();
        retarget(root, media);
        self.0 = media
            .shares_entries_with(&before)
            .then(|| (manifest.cloned(), assets.cloned(), before));
    }
}

/// Whether two members are both absent or one shared object or array.
fn shared(a: Option<&Node>, b: Option<&Node>) -> bool {
    match (a.map(Node::kind), b.map(Node::kind)) {
        (None, None) => true,
        (Some(NodeKind::Object(a)), Some(NodeKind::Object(b))) => Arc::ptr_eq(a, b),
        (Some(NodeKind::Array(a)), Some(NodeKind::Array(b))) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

/// Re-select immutable bytes after Undo/Redo/restore. Unknown or unsubstantiated
/// legacy states become unavailable; they never silently borrow newer bytes.
pub(crate) fn retarget(root: &Node, media: &mut MediaTable) {
    let Some(manifest) = root.get(FIELD).map(Node::to_value) else {
        return;
    };
    if manifest.get("version").and_then(Value::as_f64) != Some(1.) {
        return;
    }
    let Some(originals) = manifest.get("originals").and_then(Value::as_object) else {
        return;
    };
    let baselines = manifest.get("baselines").and_then(Value::as_object);
    let owner_ids = manifest
        .get("owners")
        .and_then(Value::as_object)
        .into_iter()
        .flat_map(|m| m.keys())
        .filter_map(|k| k.as_str().map(str::to_owned));
    let ids: HashSet<_> = baselines
        .into_iter()
        .flat_map(|m| m.keys())
        .filter_map(|k| k.as_str().map(str::to_owned))
        .chain(
            root.get("assets")
                .and_then(object)
                .into_iter()
                .flat_map(|m| m.iter())
                .filter(|(_, a)| a.get("originalVersion").is_some())
                .filter_map(|(id, _)| id.as_str().map(str::to_owned)),
        )
        .chain(owner_ids)
        .collect();
    for id in ids {
        let asset = root.get("assets").and_then(|a| a.get(&id));
        let selected = asset
            .and_then(|a| a.get("originalVersion"))
            .and_then(crate::model::str_of)
            .map(str::to_owned)
            .or_else(|| {
                let asset = asset?.to_value();
                let baseline = baselines?.get(&id)?;
                baseline
                    .get("descriptor")?
                    .identical(&descriptor(&asset))
                    .then(|| {
                        baseline
                            .get("original")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .flatten()
            });
        let source = selected
            .as_ref()
            .filter(|v| originals.get(v).is_some())
            .and_then(|v| {
                media
                    .get(v)
                    .filter(|entry| matches_record(entry, originals.get(v).unwrap()))
            })
            .cloned();
        if let Some(mut source) = source {
            source.id = id.as_str().into();
            if !media
                .get(&id)
                .is_some_and(|current| same_capability(current, &source))
            {
                media.insert(source);
            }
        } else {
            media.remove(&id);
        }
    }
}

pub(crate) fn matches_record(entry: &MediaEntry, record: &Value) -> bool {
    let hash = record.get("sha256").and_then(Value::as_str);
    entry.length() as f64 == record.get("length").and_then(Value::as_f64).unwrap_or(-1.)
        && entry.media_type.as_str() == record.get("mime").and_then(Value::as_str)
        && match &entry.source {
            MediaSource::File { sha256, .. } | MediaSource::Embedded { sha256, .. } => {
                sha256.as_deref() == hash && hash.is_some()
            }
            MediaSource::Memory(bytes) => {
                use sha2::{Digest, Sha256};
                hash.is_some_and(|expected| format!("{:x}", Sha256::digest(bytes)) == expected)
            }
        }
}

/// An omitted duplicate version is reconstructed only from matching embedded
/// bytes. File paths and saved string IDs alone do not certify a match.
pub(crate) fn hydrate_embedded(
    root: &Node,
    media: &mut MediaTable,
    saved: Option<&std::sync::Arc<crate::project_io::FileVersion>>,
) {
    let Some(manifest) = root.get(FIELD).map(Node::to_value) else {
        return;
    };
    if manifest.get("version").and_then(Value::as_f64) != Some(1.) {
        return;
    }
    let Some(originals) = manifest.get("originals").and_then(Value::as_object) else {
        return;
    };
    // A save omits the duplicate version of an active asset. Refresh that
    // alias from the newly written range even if the old container still
    // has matching bytes, or retarget would restore the stale file handle.
    for (asset, value) in root
        .get("assets")
        .and_then(object)
        .into_iter()
        .flat_map(|m| m.iter())
    {
        let Some(asset) = asset.as_str() else {
            continue;
        };
        let selected = value
            .get("originalVersion")
            .and_then(crate::model::str_of)
            .or_else(|| {
                let baseline = manifest.get("baselines")?.get(asset)?;
                baseline
                    .get("descriptor")?
                    .identical(&descriptor(&value.to_value()))
                    .then(|| baseline.get("original")?.as_str())
                    .flatten()
            });
        let Some(id) = selected else { continue };
        let Some(record) = originals.get(id) else {
            continue;
        };
        if validate_record(id, record).is_err() {
            continue;
        }
        if let Some(mut entry) = media
            .get(asset)
            .filter(|entry| {
                // An edit or Undo during a save may still select another
                // container. Only refresh aliases from this save's receipt.
                matches!(&entry.source, MediaSource::Embedded { file, .. }
                    if saved.is_none_or(|v| std::sync::Arc::ptr_eq(file, v)))
                    && matches_record(entry, record)
            })
            .cloned()
        {
            entry.id = id.into();
            media.insert(entry);
        }
    }
    retarget(root, media);
}

/// Has the project read the originals it names out of `archive`. Returns
/// their hashes.
pub(crate) fn hydrate_archive(
    root: &Node,
    media: &mut MediaTable,
    archive: &crate::media_archive::Archive,
    finds: &Finds,
) -> Vec<String> {
    let mut found = vec![];
    hydrate_embedded(root, media, None);
    let Some(manifest) = root.get(FIELD).map(Node::to_value) else {
        return found;
    };
    if manifest.get("version").and_then(Value::as_f64) != Some(1.) {
        return found;
    }
    let Some(originals) = manifest.get("originals").and_then(Value::as_object) else {
        return found;
    };
    for (id, record) in originals.iter() {
        let Some(id) = id.as_str() else { continue };
        if validate_record(id, record).is_err()
            || media
                .get(id)
                .is_some_and(|entry| matches_record(entry, record))
        {
            continue;
        }
        if let (Finds::OriginalsBut(not), Some(sha256)) =
            (finds, record.get("sha256").and_then(Value::as_str))
            && (not.contains(sha256) || !archive.has(sha256))
        {
            continue;
        }
        if let Some(entry) = archive.reference(
            id,
            record.get("sha256").unwrap().as_str().unwrap(),
            record.get("length").unwrap().as_f64().unwrap() as u64,
            record.get("mime").unwrap().as_str().unwrap(),
        ) {
            media.insert(entry);
            found.extend(record.get("sha256").and_then(Value::as_str).map(str::to_owned));
        }
    }
    retarget(root, media);
    found
}

pub(crate) fn redundant_active_original(
    root: &Node,
    media: &MediaTable,
    entry: &MediaEntry,
) -> bool {
    let Some(manifest) = root.get(FIELD).map(Node::to_value) else {
        return false;
    };
    if manifest.get("version").and_then(Value::as_f64) != Some(1.) {
        return false;
    }
    let Some(record) = manifest
        .get("originals")
        .and_then(|m| entry.id.as_str().and_then(|id| m.get(id)))
    else {
        return false;
    };
    if !matches_record(entry, record) {
        return false;
    }
    root.get("assets")
        .and_then(object)
        .into_iter()
        .flat_map(|m| m.iter())
        .any(|(asset, value)| {
            (value.get("originalVersion").and_then(crate::model::str_of) == entry.id.as_str()
                || asset
                    .as_str()
                    .and_then(|id| manifest.get("baselines").and_then(|b| b.get(id)))
                    .is_some_and(|baseline| {
                        baseline.get("original").and_then(Value::as_str) == entry.id.as_str()
                            && baseline
                                .get("descriptor")
                                .is_some_and(|d| d.identical(&descriptor(&value.to_value())))
                    }))
                && asset
                    .as_str()
                    .and_then(|id| media.get(id))
                    .is_some_and(|alias| matches_record(alias, record))
        })
}

fn object(node: &Node) -> Option<&pm_model::json::object_map::ObjectMap<Node>> {
    match node.kind() {
        pm_model::NodeKind::Object(m) => Some(m),
        _ => None,
    }
}

fn matches_prior(prior: &Original, current: &MediaEntry) -> bool {
    let Some(observed) = prior.observed() else {
        return false;
    };
    if same_capability(observed, current) {
        return true;
    }
    if observed.id != current.id
        || observed.revision != current.revision
        || observed.media_type != current.media_type
        || current.length() != prior.length()
        || current.media_type.as_str() != Some(prior.mime())
    {
        return false;
    }
    match &current.source {
        MediaSource::File { sha256, .. } | MediaSource::Embedded { sha256, .. } => {
            sha256.as_deref() == Some(prior.hash())
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn root(assets: &str) -> Node {
        let hash = format!("{:x}", Sha256::digest(b"tone"));
        let text = format!(
            r#"{{"assets":{assets},"nativeMediaVersions":{{"version":1,"originals":{{"v1":{{"sha256":"{hash}","length":4,"mime":"audio/wav"}}}},"owners":{{"a":["v1"]}}}}}}"#
        );
        Node::from_value(pm_model::json::parse(&text).unwrap(), 1)
    }

    /// The memo is kept only by a call that changed nothing, and a changed
    /// media table or document is walked again.
    #[test]
    fn a_retarget_is_skipped_only_while_its_inputs_are_the_same() {
        let selected = root(r#"{"a":{"originalVersion":"v1"}}"#);
        let mut media = MediaTable::default();
        media.insert(MediaEntry {
            id: "v1".into(),
            media_type: "audio/wav".into(),
            revision: "r".into(),
            source: MediaSource::Memory(Arc::from(&b"tone"[..])),
        });
        let mut memo = Retargeted::default();
        // The asset gets its original's bytes: a change, so nothing is kept.
        memo.retarget(&selected, &mut media);
        assert!(media.get("a").is_some());
        assert!(memo.0.is_none());
        // The same call again changes nothing, and that is kept.
        memo.retarget(&selected, &mut media);
        assert!(memo.0.is_some());
        let before = media.clone();
        memo.retarget(&selected, &mut media);
        assert!(media.shares_entries_with(&before));
        // Another media table is walked: the asset's bytes come back.
        media.remove("a");
        memo.retarget(&selected, &mut media);
        assert!(media.get("a").is_some());
        memo.retarget(&selected, &mut media);
        assert!(memo.0.is_some());
        // Another document is walked: the asset no longer selects a version.
        let unselected = root(r#"{"a":{}}"#);
        memo.retarget(&unselected, &mut media);
        assert!(media.get("a").is_none());
        assert!(media.get("v1").is_some());
    }
}
