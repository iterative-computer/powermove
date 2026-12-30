//! Undo/redo records.
//!
//! One [`HistoryRecord`] per committed transaction or finished gesture. A
//! record holds compact canonical bytes for the *forward* and *inverse* operations
//! captured when it was committed, decoding only for a scoped use. Undo applies the inverse as a **new,
//! increasing document revision** (never a rewind), so render, audio and
//! query readers that follow revisions see an ordinary edit.
//!
//! # Compared with the old app (`legacy/core/history.ts`)
//!
//! | Old app | Here |
//! |---|---|
//! | 1,000 entries, 256 MB serialized budget | Same ([`MAX_ENTRIES`], [`DEFAULT_MAX_BYTES`]); bytes are the canonical JSON size of the operations |
//! | Entries hold leaf patches (`forward`/`backward`) | Records hold `Op`s (leaf and id-keyed structural); a structural record also keeps its leaf-patch form for the file |
//! | Trim drops the oldest entries; a lower budget drops distant redo first | Same |
//! | New entry discards redo | Same |
//! | `squash(mark)` combines an agent run | [`DocumentStore::squash_since`](crate::DocumentStore::squash_since) |
//! | `export()`/`import()` as `{ version: 1, paths: 'composition', index, entries }` | [`HistorySnapshot::to_saved`] / [`History::from_saved`], same format (root-relative histories are canonicalized on import, dictionary-packed ones unpacked) |
//! | "Selection" entries while at the top of the stack | Selection-only entries, excluded from persistence |
//! | `external` closure entries | [`HistoryRecord::external`]: `(realm, generation, handle)`, undone by the realm through a kernel continuation (`docs/native/kernel.md`); not exported, as before |
//! | Cleanup closures when entries fall off | [`History::take_retired`] hands the kernel every retired external entry with a cleanup |
//! | Nested `begin`/`commit` depth | The kernel's open entry (`crate::tx`); [`transact`](crate::DocumentStore::transact) takes the whole command list |
//! | `packHistory` (`projectHistory.<id>` dictionary) | [`HistorySnapshot::to_saved_packed`] (content-interned records) |

use crate::project_fonts::FontStep;
use std::{collections::BTreeMap, sync::Arc};

use pm_model::canonical::canonicalize_patches;
use pm_model::json::JsonSlice;
use pm_model::ops::{Op, ops_to_value};
use pm_model::patch::{Patch, PathPart};
use pm_model::{JsString, Map, Value};

use crate::commands::Origin;

/// Most records kept (`MAX_ENTRIES`).
pub const MAX_ENTRIES: usize = 1_000;
/// Default byte budget (`DEFAULT_MAX_BYTES`).
pub const DEFAULT_MAX_BYTES: usize = 256 * 1024 * 1024;

/// An entry whose undo/redo runs in an extension realm (`history.external`).
/// The closures live in the realm; the kernel holds only this handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExternalRef {
    pub realm: u32,
    pub generation: u32,
    pub handle: u64,
    /// The realm registered a cleanup closure (`options.cleanup`), run when
    /// the entry retires ([`History::take_retired`]).
    pub cleanup: bool,
}

/// Immutable JSON, compressed only when that saves space. Operation lists
/// are canonical and retained file history keeps validated source slices.
/// A scan or save must not permanently expand the undo stack.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactJson {
    data: Arc<[u8]>,
    compressed: bool,
    len: usize,
    old_3d: bool,
    /// The text names a media record's key (`storageKey`, `fingerprint`):
    /// a scan for media records passes over the others undecoded.
    media: bool,
    exact: Option<Arc<Value>>,
    parts: Option<CompactParts>,
}

#[derive(Clone, Debug, PartialEq)]
enum CompactParts {
    Object(Arc<[(JsString, CompactJson)]>),
    Array(Arc<[CompactJson]>),
}
impl CompactJson {
    pub fn new(value: &Value) -> Self {
        let mut stored = Self::text(pm_model::json::to_canonical_string(value));
        // Runtime edits can contain non-finite numbers or signed zero. JSON
        // normalizes those, so retain their exact form in this rare case.
        if needs_exact(value) {
            stored.exact = Some(Arc::new(value.clone()));
        }
        stored
    }
    /// Preserve a plain history entry by entry: large envelopes serialize on
    /// workers instead of imposing a second serial whole-history pass on open.
    pub(crate) fn history(value: &Value) -> Self {
        let Some(entries) = value.get("entries").and_then(Value::as_array) else {
            return Self::new(value);
        };
        let mut metadata = Map::new();
        for (key, value) in value.as_object().unwrap().iter() {
            if key.as_str() != Some("entries") {
                metadata.insert(key.clone(), value.clone());
            }
        }
        let entries = pm_model::parallel::map(entries.len(), |i| Self::new(&entries[i]));
        let mut stored = Self::new(&Value::Object(metadata));
        stored.attach(vec![("entries".into(), Self::array(entries))]);
        stored
    }

    fn array(items: Vec<Self>) -> Self {
        let mut stored = Self::text("[]".into());
        stored.parts = Some(CompactParts::Array(items.into()));
        stored
    }

    fn attach(&mut self, members: Vec<(JsString, Self)>) {
        self.parts = Some(CompactParts::Object(members.into()));
    }

    fn text(text: String) -> Self {
        let old_3d = text.contains("powermove.3d.");
        let media = text.contains("\"storageKey\"") || text.contains("\"fingerprint\"");
        Self::store(text.as_bytes(), old_3d, media)
    }

    fn retained_slice(slice: JsonSlice<'_>) -> Self {
        // Only the imported operation lists use the content flags. Raw
        // retention also keeps signed zero and overflowing numbers intact.
        Self::store(slice.as_str().as_bytes(), false, false)
    }

    fn store(bytes: &[u8], old_3d: bool, media: bool) -> Self {
        let len = bytes.len();
        let (data, compressed) = if len < 256 {
            (bytes.into(), false)
        } else {
            let packed = zstd::bulk::compress(bytes, -4).expect("history compression");
            if packed.len() < len {
                (packed.into(), true)
            } else {
                (bytes.into(), false)
            }
        };
        Self {
            data,
            compressed,
            len,
            old_3d,
            media,
            exact: None,
            parts: None,
        }
    }

    pub fn value(&self) -> Value {
        if let Some(CompactParts::Array(items)) = &self.parts {
            return Value::Array(items.iter().map(Self::value).collect());
        }
        let mut value = if let Some(value) = &self.exact {
            (**value).clone()
        } else if self.compressed {
            let bytes =
                zstd::bulk::decompress(&self.data, self.len).expect("internal history bytes");
            pm_model::json::parse_file_text(&bytes).expect("internal history JSON")
        } else {
            pm_model::json::parse_file_text(&self.data).expect("internal history JSON")
        };
        if let Some(CompactParts::Object(members)) = &self.parts {
            for (key, member) in members.iter() {
                value
                    .as_object_mut()
                    .unwrap()
                    .insert(key.clone(), member.value());
            }
        }
        value
    }
}

fn needs_exact(value: &Value) -> bool {
    match value {
        Value::Number(n) => !n.is_finite() || (*n == 0.0 && n.is_sign_negative()),
        Value::Array(items) => items.iter().any(needs_exact),
        Value::Object(map) => map.iter().any(|(_, v)| needs_exact(v)),
        _ => false,
    }
}

struct PendingHistoryInner {
    gate: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    handle: std::sync::Mutex<Option<std::thread::JoinHandle<(CompactJson, Option<History>)>>>,
    done: std::sync::OnceLock<(CompactJson, History, bool)>,
    may_have_old_3d: bool,
    may_name_media: bool,
    stored_entries: Option<usize>,
}

impl std::fmt::Debug for PendingHistoryInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingHistoryInner")
            .field("ready", &self.done.get().is_some())
            .field("may_have_old_3d", &self.may_have_old_3d)
            .finish()
    }
}

impl PendingHistoryInner {
    fn wake(&self) {
        let (lock, cvar) = self.gate.as_ref();
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cvar.notify_all();
    }
}

impl Drop for PendingHistoryInner {
    fn drop(&mut self) {
        self.wake();
    }
}

/// Background-hydrated saved history for fast interactive project opens.
/// Waits briefly after open so document canonicalization and frame-0 rendering
/// run with zero CPU/memory contention; wakes immediately on first read/mutation.
#[derive(Clone, Debug)]
pub(crate) struct PendingHistory(Arc<PendingHistoryInner>);

impl PendingHistory {
    pub(crate) fn spawn(raw: pm_model::json::RawHistory, open_comp: Option<String>) -> Self {
        Self::spawn_inner(
            raw,
            open_comp,
            #[cfg(test)]
            None,
        )
    }

    fn spawn_inner(
        raw: pm_model::json::RawHistory,
        open_comp: Option<String>,
        #[cfg(test)] waiting: Option<std::sync::mpsc::Sender<()>>,
    ) -> Self {
        let may_have_old_3d =
            contains_legacy_3d_parallel(raw.json().as_str().as_bytes());
        let text = raw.json().as_str();
        let may_name_media = text.contains("storageKey")
            || text.contains("fingerprint")
            || text.contains(r"\u");
        let stored_entries = stored_entry_count(raw.json());
        let inner = Arc::new(PendingHistoryInner {
            gate: Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new())),
            handle: std::sync::Mutex::new(None),
            done: std::sync::OnceLock::new(),
            may_have_old_3d,
            may_name_media,
            stored_entries,
        });
        let gate = inner.gate.clone();
        let weak = Arc::downgrade(&inner);
        let handle = std::thread::Builder::new()
            .name("pm-history-hydrate".into())
            .spawn(move || {
                // Keep only the gate alive so dropping the last owner wakes us.
                let (lock, cvar) = gate.as_ref();
                let ready = lock.lock().unwrap_or_else(|e| e.into_inner());
                let wait_for_gate = || {
                    #[cfg(test)]
                    if let Some(waiting) = waiting {
                        waiting.send(()).unwrap();
                        drop(cvar.wait_while(ready, |ready| !*ready));
                        return;
                    }
                    drop(cvar.wait_timeout_while(
                        ready,
                        std::time::Duration::from_millis(1200),
                        |ready| !*ready,
                    ));
                };
                wait_for_gate();
                if weak.upgrade().is_none() {
                    return (CompactJson::text("null".into()), None);
                }
                History::from_saved_json(raw.json(), open_comp.as_deref())
            })
            .expect("spawn pm-history-hydrate");
        *inner.handle.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
        Self(inner)
    }

    pub(crate) fn may_have_old_3d(&self) -> bool {
        self.0.may_have_old_3d
    }

    pub(crate) fn may_name_media(&self) -> bool {
        self.0.may_name_media
    }

    pub(crate) fn entry_count(&self) -> usize {
        self.0.done.get().map(|(_, h, _)| h.len())
            .or(self.0.stored_entries)
            .unwrap_or_else(|| self.history().len())
    }

    #[cfg(test)]
    pub(crate) fn resolved(&self) -> bool {
        self.0.done.get().is_some()
    }

    fn resolve(&self) -> &(CompactJson, History, bool) {
        self.0.done.get_or_init(|| {
            self.0.wake();
            let h = self
                .0
                .handle
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            let (retained, imported) = h
                .expect("pending history handle")
                .join()
                .expect("history hydrate thread");
            let valid = imported.is_some();
            (retained, imported.unwrap_or_default(), valid)
        })
    }

    pub(crate) fn history(&self) -> &History {
        &self.resolve().1
    }

    pub(crate) fn retained(&self) -> &CompactJson {
        &self.resolve().0
    }

    pub(crate) fn into_parts(self) -> (CompactJson, Option<History>) {
        let (retained, hist, valid) = self.resolve();
        (retained.clone(), valid.then(|| hist.clone()))
    }
}

/// Count saved entries without decoding records or expanding the dictionary.
fn stored_entry_count(raw: JsonSlice<'_>) -> Option<usize> {
    let mut members: SavedMembers<'_> = raw.members()?.into_iter().collect();
    if members.get(&JsString::from("format"))
        .is_some_and(|format| format.parse().as_str() == Some(DICTIONARY_FORMAT))
    {
        members = take_object(&mut members, "history")?;
    }
    let entries = take_array(&mut members, "entries")?;
    (entries.len() <= MAX_ENTRIES).then_some(entries.len())
}

fn contains_legacy_3d_parallel(haystack: &[u8]) -> bool {
    const PREFIX: &[u8] = b"\"powermove.3d.";
    const LEGACY_TAILS: &[&[u8]] = &[
        b"scene\"",
        b"object\"",
        b"light\"",
        b"camera\"",
        b"obj-model\"",
    ];
    const MAX_LEN: usize = PREFIX.len() + 10;
    if haystack.len() < PREFIX.len() + 6 {
        return false;
    }
    let scan_slice = |buf: &[u8]| -> bool {
        let mut i = 0;
        // Escapes can hide any part of a definition. This is only a hint
        // until migration checks the decoded records during hydration.
        let limit = buf.len().saturating_sub(2);
        while i <= limit {
            let Some(off) = buf[i..=limit].iter().position(|&b| matches!(b, b'"' | b'\\')) else {
                return false;
            };
            i += off;
            if buf[i..].starts_with(br"\u") {
                return true;
            }
            if buf[i..].starts_with(PREFIX) {
                let tail = &buf[i + PREFIX.len()..];
                if LEGACY_TAILS.iter().any(|t| tail.starts_with(t)) {
                    return true;
                }
                i += PREFIX.len();
            } else {
                i += 1;
            }
        }
        false
    };
    const MIN_PARALLEL: usize = 4 * 1024 * 1024;
    if haystack.len() < MIN_PARALLEL {
        return scan_slice(haystack);
    }
    let workers = pm_model::parallel::workers();
    let chunk = haystack.len().div_ceil(workers);
    let overlap = MAX_LEN - 1;
    let hits = pm_model::parallel::map(workers, |w| {
        let start = w * chunk;
        if start >= haystack.len() {
            return false;
        }
        let end = (start + chunk + overlap).min(haystack.len());
        scan_slice(&haystack[start..end])
    });
    hits.into_iter().any(|h| h)
}

/// Operations whose decoded lifetime is scoped to an undo, redo or scan.
#[derive(Clone, Debug)]
pub struct StoredOps(CompactJson);
impl PartialEq for StoredOps {
    fn eq(&self, other: &Self) -> bool {
        if self.0 == other.0 {
            return true;
        }
        self.to_vec() == other.to_vec()
    }
}
impl From<Vec<Op>> for StoredOps {
    fn from(ops: Vec<Op>) -> Self {
        Self(CompactJson::new(&ops_to_value(&ops)))
    }
}
impl StoredOps {
    pub(crate) fn may_have_old_3d(&self) -> bool {
        self.0.old_3d
    }
    /// Whether these operations may hold a media record: false only when
    /// their text names neither `storageKey` nor `fingerprint`.
    pub(crate) fn may_name_media(&self) -> bool {
        self.0.media
    }
    pub fn to_vec(&self) -> Vec<Op> {
        pm_model::ops::ops_from_value(&self.value()).expect("validated history operations")
    }
    fn value(&self) -> Value {
        self.0.value()
    }
    pub fn iter(&self) -> std::vec::IntoIter<Op> {
        self.to_vec().into_iter()
    }
    pub fn len(&self) -> usize {
        self.iter().count()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// One undoable step.
/// The undo history a save writes, by step: the ids of the document steps
/// in order, redo steps included, and how many are applied. A record is
/// never changed in place and its id is never reused, so equal steps are
/// an equal saved history; any new, dropped or trimmed step, or a moved
/// cursor, is a different one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SavedSteps {
    ids: Vec<u64>,
    applied: usize,
}

#[derive(Clone, Debug)]
pub struct HistoryRecord {
    /// Unique for the process, never reused. Also names the document state
    /// right after this step (see [`History::state_token`]).
    pub id: u64,
    /// The undo-menu label.
    pub label: String,
    pub origin: Origin,
    /// Operations that redo the step from the state right after undo.
    pub forward: StoredOps,
    /// Operations that undo the step from the state right after it.
    pub inverse: StoredOps,
    /// Leaf-patch form (`forward`, `backward`) for the saved file, present
    /// when `forward`/`inverse` contain structural operations.
    pub(crate) saved: Option<CompactJson>,
    /// The document revision the step was committed at (0 when imported).
    pub revision: u64,
    /// Canonical serialized size, for the compatible trimming budget. Normal
    /// records occupy no more payload bytes than this after compression.
    pub bytes: usize,
    /// `Some` for an external (closure) entry: no operations, undone by its
    /// realm. Never exported (the old `export()` kept document entries only).
    pub external: Option<ExternalRef>,
    /// Interface-owned selection; agent/MCP navigation never creates these entries.
    pub selection: Option<Arc<(crate::selection::Selection, crate::selection::Selection)>>,
    /// The project's fonts on either side, for a step that changed them.
    pub(crate) fonts: Option<Arc<FontStep>>,
    /// Optional Interface selection belonging to a document command. Runtime only.
    pub document_selection: Option<Arc<(crate::selection::Selection, crate::selection::Selection)>>,
    /// The digest of the form the file stores for this step, computed once
    /// and shared by every copy ([`History::identity`]).
    digest: Arc<std::sync::OnceLock<String>>,
    /// The assets the step refers to ([`Self::referenced_assets`]), found
    /// once and shared by every copy.
    assets: Arc<std::sync::OnceLock<Box<[String]>>>,
    /// The step's entry exactly as the saved history writes it
    /// ([`Self::saved_text`]), made once and shared by every copy.
    saved_text: Arc<std::sync::OnceLock<SavedText>>,
    /// The step's entry in the packed history form ([`Self::packed_text`]),
    /// made once and shared by every copy.
    packed_text: Arc<std::sync::OnceLock<PackedText>>,
}

/// One step's saved entry as the packed history form (`pack`) sees it:
/// each patch written whole, or a record array's metadata and the canonical
/// text of each item it holds, all kept once, compressed. A save assigns
/// record ids across steps from these texts instead of re-serializing every
/// layer of every step.
#[derive(Debug)]
pub(crate) struct PackedText {
    data: Box<[u8]>,
    len: usize,
    /// Forward then backward: what each patch is.
    sides: [Vec<PackedPiece>; 2],
}
#[derive(Debug)]
enum PackedPiece {
    /// `{"patch": <text>}`.
    Whole(std::ops::Range<usize>),
    /// `{"patch": <meta>, "refs": [ids of items]}`.
    Records {
        meta: std::ops::Range<usize>,
        items: Vec<std::ops::Range<usize>>,
    },
}
impl PackedText {
    fn text(&self) -> String {
        let bytes = zstd::bulk::decompress(&self.data, self.len).expect("internal history bytes");
        String::from_utf8(bytes).expect("canonical history text")
    }
    /// Whether the step gives `pack` any record: a record array with at
    /// least one item (an empty one alone leaves the history plain).
    fn has_records(&self) -> bool {
        self.sides
            .iter()
            .flatten()
            .any(|p| matches!(p, PackedPiece::Records { items, .. } if !items.is_empty()))
    }
}

/// One step's saved entry as canonical JSON text, compressed: what
/// `to_saved` writes for it before its label. A save writes these bytes
/// instead of rebuilding and serializing the step again.
#[derive(Debug)]
pub(crate) struct SavedText {
    data: Box<[u8]>,
    len: usize,
    /// What reading the entry back finds (`History::import` of a history
    /// saved with composition paths, which never consults the open
    /// composition), for the file guard.
    import: Result<ImportFacts, String>,
}
/// What `History::import` makes of one saved entry, as the file guard asks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ImportFacts {
    /// The imported record's byte size (the import budget's measure).
    pub bytes: usize,
    /// The entry is saved as id-keyed operations rather than leaf patches.
    pub operations: bool,
}
impl SavedText {
    fn text(&self) -> String {
        let bytes = zstd::bulk::decompress(&self.data, self.len).expect("internal history bytes");
        String::from_utf8(bytes).expect("canonical history text")
    }
}

impl HistoryRecord {
    /// SHA-256 of the forward and backward lists the file stores for this
    /// step (`to_saved`'s entry, label aside).
    fn digest(&self) -> &str {
        self.digest.get_or_init(|| {
            let (forward, backward) = match self.saved_form() {
                Some((f, b)) => (
                    Value::Array(f.iter().map(Patch::to_value).collect()),
                    Value::Array(b.iter().map(Patch::to_value).collect()),
                ),
                None => (self.forward.value(), self.inverse.value()),
            };
            let mut form = vec![forward, backward];
            form.extend(self.fonts.as_ref().map(|fonts| fonts.to_value()));
            let form = Value::Array(form);
            pm_model::hash::sha256_hex(pm_model::json::to_canonical_string(&form).as_bytes())
        })
    }

    pub fn is_document(&self) -> bool {
        self.external.is_none() && self.selection.is_none()
    }

    /// The leaf patches the file stores for this record (`forward`,
    /// `backward`). `None` for a structural edit too large to keep whole: it
    /// saves as operations, and its entry costs what it changed.
    /// The asset ids the step's operations refer to: what its patches add
    /// under `assets`, and the originals of anything undoing or redoing it
    /// would put back (a deleted layer's value). A save keeps those media
    /// live. The step's operations never change, so they are read once: a
    /// save asks every step, and inflating a long history's stored
    /// operations on each save made every save slow.
    pub(crate) fn referenced_assets(&self) -> &[String] {
        self.assets.get_or_init(|| {
            let mut ids = std::collections::HashSet::new();
            let mut add_keys = |v: Option<&Value>, ids: &mut std::collections::HashSet<String>| {
                if let Some(Value::Object(map)) = v {
                    ids.extend(map.keys().filter_map(|k| k.as_str().map(str::to_owned)));
                }
            };
            let ops: Vec<Op> = self.forward.iter().chain(self.inverse.iter()).collect();
            if self.saved.is_some()
                && let Some((f, b)) = self.saved_form()
            {
                for p in f.iter().chain(b.iter()) {
                    crate::project_io::collect_patch_assets(p, &mut ids, &mut add_keys);
                }
            } else {
                for op in &ops {
                    if let Op::Leaf(p) = op {
                        crate::project_io::collect_patch_assets(p, &mut ids, &mut add_keys);
                    }
                }
            }
            for op in &ops {
                // A deleted layer's value is what Undo would reinsert.
                let value = match op {
                    Op::Leaf(p) => p.value.as_ref(),
                    Op::Insert { value, .. } => Some(value),
                    _ => None,
                };
                if let Some(value) = value {
                    crate::commands::scene3d::collect_original_assets(value, &mut ids);
                }
            }
            let mut ids: Vec<String> = ids.into_iter().collect();
            ids.sort();
            ids.into()
        })
    }
    /// Finds what a save asks of this step (the assets it reaches, the
    /// digest of its saved form) ahead of the save. Both are found once and
    /// shared by every copy of the step, so this may run on any thread.
    pub(crate) fn warm(&self) {
        self.referenced_assets();
        if self.is_document() {
            self.digest();
            self.saved_text();
            self.packed_text();
        }
    }
    /// The entry `to_saved` writes for this step, less its label: the
    /// canonical `{"backward":…,"forward":…` exactly as that export
    /// serializes it. Built once from the same values the export builds.
    pub(crate) fn saved_text(&self) -> &SavedText {
        self.saved_forms();
        self.saved_text.get().expect("saved forms")
    }
    /// The step's entry as `pack` reads it, made once.
    pub(crate) fn packed_text(&self) -> &PackedText {
        self.saved_forms();
        self.packed_text.get().expect("saved forms")
    }
    /// Both saved forms of the step and what importing it finds, from one
    /// decoding of its saved lists.
    fn saved_forms(&self) {
        if self.saved_text.get().is_some() && self.packed_text.get().is_some() {
            return;
        }
        let (forward, backward) = self.saved_sides();
        self.packed_text
            .get_or_init(|| packed_form(&forward, &backward));
        self.saved_text
            .get_or_init(|| saved_form_text(&self.label, self.fonts_text(), forward, backward));
    }
    /// The entry's `fonts` member with the comma before it, or nothing.
    fn fonts_text(&self) -> String {
        self.fonts.as_ref().map_or_else(String::new, |fonts| {
            let mut text = String::from(",\"fonts\":");
            pm_model::json::write::write_canonical(&fonts.to_value(), &mut text);
            text
        })
    }
    /// The forward and backward lists `to_saved` stores for this step.
    fn saved_sides(&self) -> (Value, Value) {
        let list = |p: Vec<Patch>| Value::Array(p.iter().map(Patch::to_value).collect());
        match self.saved_form() {
            Some((forward, backward)) => (list(forward), list(backward)),
            None => (self.forward.value(), self.inverse.value()),
        }
    }
    /// What `History::import` makes of this step's saved entry.
    pub(crate) fn import_facts(&self) -> Result<ImportFacts, String> {
        self.saved_text().import.clone()
    }
    pub(crate) fn saved_form(&self) -> Option<(Vec<Patch>, Vec<Patch>)> {
        if let Some(saved) = &self.saved {
            let value = saved.value();
            let sides = value.as_array().expect("patch pair");
            let patches = |v: &Value| {
                v.as_array()
                    .unwrap()
                    .iter()
                    .map(|p| Patch::from_value(p).unwrap())
                    .collect()
            };
            return Some((patches(&sides[0]), patches(&sides[1])));
        }
        let leaves = |ops: &[Op]| {
            ops.iter()
                .map(|op| match op {
                    Op::Leaf(p) => Some(p.clone()),
                    _ => None,
                })
                .collect::<Option<Vec<_>>>()
        };
        Some((
            leaves(&self.forward.to_vec())?,
            leaves(&self.inverse.to_vec())?,
        ))
    }
}

/// A step's saved entry as text (less its label) and what importing it finds.
fn saved_form_text(label: &str, fonts: String, forward: Value, backward: Value) -> SavedText {
    use pm_model::json::write::write_canonical;
    let mut entry = Map::new();
    entry.insert("label", Value::from(label));
    entry.insert("forward", forward);
    entry.insert("backward", backward);
    let entry = Value::Object(entry);
    // The file guard's test for id-keyed operations, on this entry.
    let operations = ["forward", "backward"].iter().any(|side| {
        entry
            .get(side)
            .and_then(Value::as_array)
            .is_some_and(|ops| {
                ops.iter().any(|op| {
                    let op = op.get("patch").unwrap_or(op);
                    op.get("op").and_then(Value::as_str).is_some()
                })
            })
    });
    let import = import_entry_bytes(&entry, None).map(|bytes| ImportFacts { bytes, operations });
    let mut text = String::from("{\"backward\":");
    write_canonical(entry.get("backward").expect("backward"), &mut text);
    text.push_str(&fonts);
    text.push_str(",\"forward\":");
    write_canonical(entry.get("forward").expect("forward"), &mut text);
    let len = text.len();
    SavedText {
        data: zstd::bulk::compress(text.as_bytes(), 1)
            .expect("history compression")
            .into(),
        len,
        import,
    }
}

/// A step's entry as `pack` reads it: each patch whole, or a record array's
/// metadata and its items.
fn packed_form(forward: &Value, backward: &Value) -> PackedText {
    use pm_model::json::write::write_canonical;
    fn put(text: &mut String, value: &Value) -> std::ops::Range<usize> {
        let start = text.len();
        write_canonical(value, text);
        start..text.len()
    }
    let side = |list: &Value, text: &mut String| -> Vec<PackedPiece> {
        list.as_array()
            .map(|patches| {
                patches
                    .iter()
                    .map(|patch| {
                        if !record_array_patch(patch) {
                            return PackedPiece::Whole(put(text, patch));
                        }
                        let object = patch.as_object().expect("checked");
                        let mut meta = Map::new();
                        for (key, value) in object.iter() {
                            if key.as_str() != Some("value") {
                                meta.insert(key.clone(), value.clone());
                            }
                        }
                        let meta = put(text, &Value::Object(meta));
                        let items = object
                            .get("value")
                            .and_then(Value::as_array)
                            .expect("checked")
                            .iter()
                            .map(|item| put(text, item))
                            .collect();
                        PackedPiece::Records { meta, items }
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut text = String::new();
    let sides = [side(forward, &mut text), side(backward, &mut text)];
    let len = text.len();
    PackedText {
        data: zstd::bulk::compress(text.as_bytes(), 1)
            .expect("history compression")
            .into(),
        len,
        sides,
    }
}

pub(crate) fn ops_bytes(ops: &[Op]) -> usize {
    pm_model::json::to_canonical_string(&ops_to_value(ops)).len()
}

fn patches_bytes(patches: &[Patch]) -> usize {
    let value = Value::Array(patches.iter().map(Patch::to_value).collect());
    pm_model::json::to_canonical_string(&value).len()
}

/// Process-unique ids for records and document states.
pub(crate) fn next_token() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// What a [`History`] holds, for menus and diagnostics (`PM.hist.stats()`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryStats {
    pub entries: usize,
    pub applied: usize,
    pub bytes: usize,
    pub max_bytes: usize,
}

/// The undo/redo stack. The first `cursor` records are applied.
#[derive(Clone, Debug)]
pub struct History {
    entries: Vec<HistoryRecord>,
    cursor: usize,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    /// The state token of "no record applied": the opened document, or the
    /// state after the newest record trimmed from the bottom.
    base_token: u64,
    /// External entries with a cleanup that fell off the stack, waiting for
    /// the kernel to ask their realm to run it.
    retired: Vec<ExternalRef>,
    /// The file guard's verdict on document states it has judged, by state
    /// token, each with the outside-write count it was judged under.
    guard_states: GuardStates,
    /// Steps a follow-up joined ([`Self::join_follow_up`]): old id to the id
    /// of the step that holds it now, so a mark or an Undo button made
    /// before still names it.
    joined: std::collections::HashMap<u64, u64>,
}
/// Shared by a history and its snapshots: whether a document state (named
/// by its token, judged under an outside-write count) needs the native
/// reader (the project file guard).
pub(crate) type GuardStates = Arc<std::sync::Mutex<GuardMemo>>;
#[derive(Debug, Default)]
pub(crate) struct GuardMemo {
    /// Whether each judged state (by token) needs the native reader. Only
    /// kept while no write outside the history has happened.
    pub states: std::collections::HashMap<u64, bool>,
    /// Saves that had to replay the whole history (diagnostics, tests).
    pub full_replays: u64,
}

impl Default for History {
    fn default() -> Self {
        History::new()
    }
}

/// A position to squash back to ([`History::mark`]; `PM.hist.mark()`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HistoryMark {
    top_id: Option<u64>,
}

/// A frozen copy of the stack for a save running on another thread.
#[derive(Clone, Debug)]
pub struct HistorySnapshot {
    records: Vec<HistoryRecord>,
    cursor: usize,
    base_token: u64,
    guard_states: GuardStates,
}

impl History {
    pub fn new() -> History {
        History::with_limits(MAX_ENTRIES, DEFAULT_MAX_BYTES)
    }

    pub fn with_limits(max_entries: usize, max_bytes: usize) -> History {
        History {
            entries: Vec::new(),
            cursor: 0,
            total_bytes: 0,
            max_entries,
            max_bytes,
            base_token: next_token(),
            guard_states: Default::default(),
            retired: Vec::new(),
            joined: Default::default(),
        }
    }

    pub fn can_undo(&self) -> bool {
        self.cursor > 0
    }

    pub fn can_redo(&self) -> bool {
        self.cursor < self.entries.len()
    }

    /// The record undo would revert.
    pub fn peek_undo(&self) -> Option<&HistoryRecord> {
        self.cursor.checked_sub(1).and_then(|i| self.entries.get(i))
    }

    /// The record redo would reapply.
    pub fn peek_redo(&self) -> Option<&HistoryRecord> {
        self.entries.get(self.cursor)
    }

    /// Label of the step undo would revert (`PM.hist.label()`).
    pub fn undo_label(&self) -> Option<&str> {
        self.peek_undo().map(|r| r.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.peek_redo().map(|r| r.label.as_str())
    }

    /// Labels, oldest first (`PM.hist.list()`).
    pub fn labels(&self) -> Vec<&str> {
        self.entries.iter().map(|r| r.label.as_str()).collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Number of applied records (the undo depth).
    pub fn applied(&self) -> usize {
        self.cursor
    }

    pub fn records(&self) -> &[HistoryRecord] {
        &self.entries
    }

    pub fn stats(&self) -> HistoryStats {
        HistoryStats {
            entries: self.entries.len(),
            applied: self.cursor,
            bytes: self.total_bytes,
            max_bytes: self.max_bytes,
        }
    }

    /// Names the document state the stack is at: the id of the newest
    /// applied record, or the base token. Two moments with the same token
    /// hold the same document content (that is how "dirty" is decided).
    pub fn state_token(&self) -> u64 {
        self.entries[..self.cursor]
            .iter()
            .rev()
            .find(|r| r.selection.is_none())
            .map_or(self.base_token, |r| r.id)
    }

    /// Lowers (or raises) the byte budget and trims to it (`Memory.trim`):
    /// distant redo first, then the oldest steps; the newest step stays.
    pub fn set_max_bytes(&mut self, max_bytes: usize) {
        let before = self.entries.len();
        self.max_bytes = max_bytes;
        while self.total_bytes > self.max_bytes && self.entries.len() > 1 {
            if self.cursor < self.entries.len() {
                let removed = self.entries.pop().expect("non-empty");
                self.retire(&removed);
                self.total_bytes -= removed.bytes;
            } else {
                self.drop_oldest();
            }
        }
        if self.entries.len() < before {
            crate::memory::pressure_relief();
        }
    }

    fn retire(&mut self, removed: &HistoryRecord) {
        if let Some(ext) = removed.external
            && ext.cleanup
        {
            self.retired.push(ext);
        }
    }

    /// External entries with a cleanup that left the stack since the last
    /// call (trimmed, discarded redo, cleared). Oldest first.
    pub fn take_retired(&mut self) -> Vec<ExternalRef> {
        std::mem::take(&mut self.retired)
    }

    /// The end of it: everything it had that needs a cleanup.
    pub(crate) fn let_go(mut self) -> Vec<ExternalRef> {
        self.clear();
        self.take_retired()
    }
    pub(crate) fn retired_too(&mut self, more: Vec<ExternalRef>) {
        self.retired.extend(more);
    }
    pub(crate) fn with_same_limits(&self) -> History {
        History::with_limits(self.max_entries, self.max_bytes)
    }

    /// `PM.hist.clear()`: drops every entry (cleanups retire).
    pub fn clear(&mut self) {
        let entries = std::mem::take(&mut self.entries);
        for r in &entries {
            self.retire(r);
        }
        self.total_bytes = 0;
        self.cursor = 0;
        self.base_token = next_token();
        self.joined.clear();
        self.guard_states
            .lock()
            .expect("guard states")
            .states
            .clear();
    }

    fn drop_oldest(&mut self) {
        let removed = self.entries.remove(0);
        self.retire(&removed);
        self.total_bytes -= removed.bytes;
        if self.cursor > 0 {
            self.cursor -= 1;
            // "No record applied" now means "after the removed one".
            if removed.selection.is_none() {
                self.base_token = removed.id;
            }
        } else {
            // A redo record went; the base state is unchanged.
        }
    }

    /// `trim()`: entries over the count, or over the byte budget while more
    /// than one remains, are dropped oldest first.
    fn trim(&mut self) {
        while self.entries.len() > self.max_entries
            || self.total_bytes > self.max_bytes && self.entries.len() > 1
        {
            self.drop_oldest();
        }
        self.cursor = self.cursor.min(self.entries.len());
    }

    pub(crate) fn discard_redo(&mut self) {
        let removed: Vec<HistoryRecord> = self.entries.drain(self.cursor..).collect();
        for r in &removed {
            self.retire(r);
            self.total_bytes -= r.bytes;
        }
    }

    /// Pushes a committed step, discarding redo. Returns the record id.
    pub(crate) fn push(
        &mut self,
        label: String,
        origin: Origin,
        forward: Vec<Op>,
        inverse: Vec<Op>,
        saved: Option<(Vec<Patch>, Vec<Patch>)>,
        revision: u64,
    ) -> u64 {
        self.discard_redo();
        let bytes = match &saved {
            Some((f, b)) => {
                patches_bytes(f) + patches_bytes(b) + ops_bytes(&forward) + ops_bytes(&inverse)
            }
            None => ops_bytes(&forward) + ops_bytes(&inverse),
        };
        let id = next_token();
        self.entries.push(HistoryRecord {
            id,
            label,
            origin,
            forward: forward.into(),
            inverse: inverse.into(),
            saved: saved.map(|(f, b)| {
                CompactJson::new(&Value::Array(vec![
                    Value::Array(f.iter().map(Patch::to_value).collect()),
                    Value::Array(b.iter().map(Patch::to_value).collect()),
                ]))
            }),
            revision,
            bytes,
            external: None,
            selection: None,
            document_selection: None,
            fonts: None,
            digest: Default::default(),
            assets: Default::default(),
            saved_text: Default::default(),
            packed_text: Default::default(),
        });
        self.total_bytes += bytes;
        self.cursor = self.entries.len();
        self.trim();
        id
    }

    /// The step just pushed changed the project's fonts too.
    pub(crate) fn step_fonts(&mut self, fonts: Option<Arc<FontStep>>) {
        if let Some(record) = self.entries.last_mut() {
            record.fonts = fonts;
        }
    }
    /// The steps that changed the project's fonts, and how many are applied.
    pub(crate) fn font_steps(&self) -> (Vec<&FontStep>, usize) {
        let steps = |records: &[HistoryRecord]| records.iter().filter(|r| r.fonts.is_some()).count();
        (
            self.entries.iter().filter_map(|r| r.fonts.as_deref()).collect(),
            steps(&self.entries[..self.cursor]),
        )
    }
    /// The fonts the nearest of those steps left the project with.
    pub(crate) fn fonts_now(&self) -> Option<&Option<Value>> {
        let (steps, applied) = self.font_steps();
        match applied.checked_sub(1) {
            Some(last) => Some(&steps[last].after),
            None => steps.first().map(|next| &next.before),
        }
    }

    /// `history.external(label, undo, redo, options)`: pushes a closure entry
    /// (discarding redo, as any push). `bytes` is `max(256, options.bytes)`.
    pub(crate) fn push_external(
        &mut self,
        label: String,
        origin: Origin,
        external: ExternalRef,
        bytes: usize,
        revision: u64,
    ) -> u64 {
        self.discard_redo();
        let bytes = bytes.max(256);
        let id = next_token();
        self.entries.push(HistoryRecord {
            id,
            label,
            origin,
            forward: Vec::new().into(),
            inverse: Vec::new().into(),
            saved: None,
            revision,
            bytes,
            external: Some(external),
            selection: None,
            document_selection: None,
            fonts: None,
            digest: Default::default(),
            assets: Default::default(),
            saved_text: Default::default(),
            packed_text: Default::default(),
        });
        self.total_bytes += bytes;
        self.cursor = self.entries.len();
        self.trim();
        id
    }

    pub(crate) fn document_selection(
        &mut self,
        before: crate::Selection,
        after: crate::Selection,
        revision: u64,
    ) {
        if self.can_redo() {
            return;
        }
        let Some(record) = self.entries.last_mut() else {
            return;
        };
        if !record.is_document()
            || record.origin != Origin::Interface
            || record.revision != revision
        {
            return;
        }
        if record.document_selection.is_none() && before == after {
            return;
        }
        let before = if let Some(previous) = record.document_selection.take() {
            let bytes = previous.0.encoded_bytes() + previous.1.encoded_bytes();
            record.bytes -= bytes;
            self.total_bytes -= bytes;
            previous.0.clone()
        } else {
            before
        };
        let bytes = before.encoded_bytes() + after.encoded_bytes();
        record.document_selection = Some(Arc::new((before, after)));
        record.bytes += bytes;
        self.total_bytes += bytes;
        self.trim();
    }

    pub(crate) fn push_selection(
        &mut self,
        before: crate::selection::Selection,
        after: crate::selection::Selection,
    ) -> Option<u64> {
        if before == after || self.can_redo() {
            return None;
        }
        let bytes = before.encoded_bytes() + after.encoded_bytes();
        let id = next_token();
        self.entries.push(HistoryRecord {
            id,
            label: "Selection".into(),
            origin: Origin::Interface,
            forward: Vec::new().into(),
            inverse: Vec::new().into(),
            saved: None,
            revision: 0,
            bytes,
            external: None,
            selection: Some(Arc::new((before, after))),
            document_selection: None,
            fonts: None,
            digest: Default::default(),
            assets: Default::default(),
            saved_text: Default::default(),
            packed_text: Default::default(),
        });
        self.total_bytes += bytes;
        self.cursor = self.entries.len();
        self.trim();
        Some(id)
    }

    /// Shared retention: distant redo first, then the oldest undo; keep
    /// the latest edit in every project even when it exceeds the budget.
    pub(crate) fn trim_one_shared(&mut self) -> bool {
        if self.entries.len() <= 1 {
            return false;
        }
        if self.can_redo() {
            let removed = self.entries.pop().expect("non-empty");
            self.retire(&removed);
            self.total_bytes -= removed.bytes;
        } else {
            self.drop_oldest();
        }
        true
    }

    /// Removes `n` records from the top (journal replay of a squash).
    pub(crate) fn pop_top(&mut self, n: usize) {
        for _ in 0..n.min(self.entries.len()) {
            let removed = self.entries.pop().expect("non-empty");
            self.total_bytes -= removed.bytes;
        }
        self.cursor = self.cursor.min(self.entries.len());
    }

    pub(crate) fn mark_undone(&mut self) {
        debug_assert!(self.cursor > 0);
        self.cursor -= 1;
    }

    pub(crate) fn mark_redone(&mut self) {
        debug_assert!(self.cursor < self.entries.len());
        self.cursor += 1;
    }

    /// A position to squash back to later (`PM.hist.mark()`).
    pub fn mark(&self) -> HistoryMark {
        HistoryMark {
            top_id: self.peek_undo().map(|r| r.id),
        }
    }

    /// How many records are below `mark`, while it is still in the stack.
    pub(crate) fn position(&self, mark: &HistoryMark) -> Option<usize> {
        match mark.top_id {
            None => Some(0),
            Some(id) => {
                let id = self.current_id(id);
                Some(self.entries.iter().position(|r| r.id == id)? + 1)
            }
        }
    }

    /// The id the step `id` has now, if follow-ups joined it since.
    pub(crate) fn current_id(&self, mut id: u64) -> u64 {
        while let Some(&now) = self.joined.get(&id) {
            id = now;
        }
        id
    }

    /// Whether a follow-up has a step to join: the newest applied step that
    /// is not a selection is a document step.
    pub(crate) fn follow_up_target(&self, below: usize) -> Option<usize> {
        let at = self.entries[..below]
            .iter()
            .rposition(|r| r.selection.is_none())?;
        self.entries[at].is_document().then_some(at)
    }

    /// Joins the step just pushed to the document step below it, which keeps
    /// its label, origin and selection: one Undo takes back an edit together
    /// with what an extension wrote in answer to it. Selections made between
    /// the two stay steps above it. Returns the step's old and new id.
    pub(crate) fn join_follow_up(&mut self) -> Option<(u64, u64)> {
        let top = self.entries.len().checked_sub(1)?;
        if self.cursor != self.entries.len() || !self.entries[top].is_document() {
            return None;
        }
        let at = self.follow_up_target(top)?;
        let follow_up = self.entries.pop()?;
        let above = self.entries.split_off(at + 1);
        let step = self.entries.pop()?;
        self.total_bytes -= follow_up.bytes + step.bytes;
        self.cursor = self.entries.len();
        let (old, label, origin) = (step.id, step.label.clone(), step.origin);
        let selection = step.document_selection.clone();
        let new = self.push_combined(&[step, follow_up], label, origin);
        if let Some(selection) = selection {
            let bytes = selection.0.encoded_bytes() + selection.1.encoded_bytes();
            let step = self.entries.last_mut().expect("pushed");
            step.document_selection = Some(selection);
            step.bytes += bytes;
            self.total_bytes += bytes;
        }
        self.entries.extend(above);
        self.cursor = self.entries.len();
        self.joined.insert(old, new);
        Some((old, new))
    }

    /// `squash(mark, label)`: combines every record pushed since `mark` into
    /// one. `None` unless the mark is still in the stack and nothing is
    /// undone. Returns the new record id (or the single record's id when
    /// there was only one).
    /// The step is `origin`'s, or that of the first record in it.
    pub(crate) fn squash_since(&mut self, mark: &HistoryMark, label: &str, origin: Option<Origin>) -> Option<u64> {
        let base = self.position(mark)?;
        if base > self.cursor || self.cursor != self.entries.len() || base == self.entries.len() {
            return None;
        }
        if self.entries[base..].iter().any(|r| !r.is_document()) {
            return None;
        }
        let tail: Vec<HistoryRecord> = self.entries.drain(base..).collect();
        for r in &tail {
            self.total_bytes -= r.bytes;
        }
        self.cursor = self.entries.len();
        let origin = origin.unwrap_or(tail[0].origin);
        Some(self.push_combined(&tail, label.to_owned(), origin))
    }

    /// Pushes `tail` (consecutive document steps, taken off the stack) as one.
    fn push_combined(&mut self, tail: &[HistoryRecord], label: String, origin: Origin) -> u64 {
        let forward: Vec<Op> = tail.iter().flat_map(|r| r.forward.iter()).collect();
        let inverse: Vec<Op> = tail.iter().rev().flat_map(|r| r.inverse.iter()).collect();
        // Whole-value forms join only when every step has one and together
        // they stay as small as one step's may be: an agent's hundred added
        // layers would otherwise hold a hundred copies of the layer list.
        let whole: usize = tail.iter().filter_map(|r| r.saved.as_ref()).map(|s| s.len).sum();
        let saved = if whole > 0 && whole <= crate::document::SAVED_FORM_BYTES {
            tail.iter()
                .map(HistoryRecord::saved_form)
                .collect::<Option<Vec<_>>>()
                .map(|forms| {
                    let backward = forms.iter().rev().flat_map(|(_, b)| b.iter().cloned());
                    let backward = backward.collect();
                    (
                        forms.iter().flat_map(|(f, _)| f.clone()).collect(),
                        backward,
                    )
                })
        } else {
            None
        };
        let revision = tail.last().map_or(0, |r| r.revision);
        let id = self.push(label, origin, forward, inverse, saved, revision);
        self.step_fonts(FontStep::joined(tail.iter().filter_map(|r| r.fonts.as_ref())));
        id
    }

    /// Squash only contiguous records owned by a turn, preserving every
    /// foreign record in place. Redo histories and expired marks are refused.
    pub(crate) fn squash_segments(
        &mut self,
        mark: &HistoryMark,
        owned: &std::collections::HashSet<u64>,
        label: &str,
    ) -> Option<Vec<u64>> {
        let base = self.position(mark)?;
        if self.cursor != self.entries.len() || base > self.cursor {
            return None;
        }
        let mut result = self.entries[..base].to_vec();
        let mut ids = Vec::new();
        let mut at = base;
        while at < self.entries.len() {
            if !owned.contains(&self.entries[at].id) || !self.entries[at].is_document() {
                result.push(self.entries[at].clone());
                at += 1;
                continue;
            }
            let start = at;
            while at < self.entries.len()
                && owned.contains(&self.entries[at].id)
                && self.entries[at].is_document()
            {
                at += 1;
            }
            let mut segment = History::with_limits(usize::MAX, usize::MAX);
            segment.entries = self.entries[start..at].to_vec();
            segment.cursor = segment.entries.len();
            segment.total_bytes = segment.entries.iter().map(|r| r.bytes).sum();
            let name = if ids.is_empty() {
                label.to_owned()
            } else {
                format!("{label} (cont.)")
            };
            let id = segment.squash_since(&HistoryMark { top_id: None }, &name, None)?;
            ids.push(id);
            result.extend(segment.entries);
        }
        if ids.is_empty() {
            return None;
        }
        self.entries = result;
        self.cursor = self.entries.len();
        self.total_bytes = self.entries.iter().map(|r| r.bytes).sum();
        Some(ids)
    }

    /// Identity of the undo history a save writes: equal for this history
    /// and the one a file it saved opens with (the steps `to_saved()` keeps,
    /// their labels and forms, and how many are applied). Each step's form
    /// is hashed once.
    pub fn identity(&self) -> String {
        history_identity(&self.entries, self.cursor)
    }

    /// The steps a save writes, by identity: see [`SavedSteps`].
    pub(crate) fn saved_steps(&self) -> SavedSteps {
        history_steps(&self.entries, self.cursor)
    }

    /// A copy for a save on another thread (records are shared, not copied).
    /// Whether both save as the same `to_saved()` form, compared record by
    /// record without building it. A false answer may still mean equal saves
    /// (an entry kept as operations on one side), never the reverse.
    pub fn saves_as(&self, other: &History) -> bool {
        fn documents(records: &[HistoryRecord]) -> impl Iterator<Item = &HistoryRecord> {
            records.iter().filter(|r| r.is_document())
        }
        documents(&self.entries).count() == documents(&other.entries).count()
            && documents(&self.entries[..self.cursor]).count()
                == documents(&other.entries[..other.cursor]).count()
            && documents(&self.entries)
                .zip(documents(&other.entries))
                .all(|(a, b)| {
                    a.label == b.label
                        && a.fonts == b.fonts
                        && ((a.forward == b.forward && a.inverse == b.inverse)
                            || a.saved_form() == b.saved_form())
                })
    }
    /// Whether `self`'s document steps are `saved`'s, consecutive runs of
    /// them merged into one step as a squash merges them (operations
    /// concatenated in order), with nothing to redo on either side. Every
    /// undo state of `self` is then one of `saved`'s.
    pub fn regroups(&self, saved: &History) -> bool {
        fn documents(records: &[HistoryRecord]) -> Vec<&HistoryRecord> {
            records.iter().filter(|r| r.is_document()).collect()
        }
        fn merged(run: &[&HistoryRecord], step: &HistoryRecord) -> bool {
            if step.fonts != FontStep::joined(run.iter().filter_map(|r| r.fonts.as_ref())) {
                return false;
            }
            let forward: Vec<Op> = run.iter().flat_map(|r| r.forward.iter()).collect();
            let inverse: Vec<Op> = run.iter().rev().flat_map(|r| r.inverse.iter()).collect();
            if step.forward.to_vec() == forward && step.inverse.to_vec() == inverse {
                return true;
            }
            let forms: Option<Vec<_>> = run.iter().map(|r| r.saved_form()).collect();
            forms.zip(step.saved_form()).is_some_and(|(forms, (f, b))| {
                let fwd: Vec<_> = forms.iter().flat_map(|(f, _)| f.iter().cloned()).collect();
                let bwd: Vec<_> = forms
                    .iter()
                    .rev()
                    .flat_map(|(_, b)| b.iter().cloned())
                    .collect();
                f == fwd && b == bwd
            })
        }
        if self.can_redo() || saved.can_redo() {
            return false;
        }
        let (mine, theirs) = (documents(&self.entries), documents(&saved.entries));
        let mut next = 0;
        for step in mine {
            let start = next;
            loop {
                if next == theirs.len() {
                    return false;
                }
                next += 1;
                if merged(&theirs[start..next], step) {
                    break;
                }
            }
        }
        next == theirs.len()
    }
    /// Saves of this history whose file guard replayed the whole history.
    #[cfg(test)]
    pub(crate) fn full_replays(&self) -> u64 {
        self.guard_states.lock().expect("guard states").full_replays
    }
    /// How many state verdicts the file guard keeps for this history.
    #[cfg(test)]
    pub(crate) fn guard_verdicts(&self) -> usize {
        self.guard_states.lock().expect("guard states").states.len()
    }
    pub fn snapshot(&self) -> HistorySnapshot {
        HistorySnapshot {
            records: self.entries.clone(),
            cursor: self.cursor,
            base_token: self.base_token,
            guard_states: self.guard_states.clone(),
        }
    }
}

impl HistorySnapshot {
    pub(crate) fn identity(&self) -> String {
        history_identity(&self.records, self.cursor)
    }

    pub(crate) fn saved_steps(&self) -> SavedSteps {
        history_steps(&self.records, self.cursor)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

fn history_identity(records: &[HistoryRecord], cursor: usize) -> String {
    let mut text = String::new();
    let applied = records[..cursor].iter().filter(|r| r.is_document()).count();
    text.push_str(&applied.to_string());
    for r in records.iter().filter(|r| r.is_document()) {
        text.push('\n');
        text.push_str(r.digest());
        text.push_str(&pm_model::json::to_canonical_string(&Value::from(
            r.label.as_str(),
        )));
    }
    pm_model::hash::sha256_hex(text.as_bytes())
}

fn history_steps(records: &[HistoryRecord], cursor: usize) -> SavedSteps {
    SavedSteps {
        ids: records
            .iter()
            .filter(|r| r.is_document())
            .map(|r| r.id)
            .collect(),
        applied: records[..cursor].iter().filter(|r| r.is_document()).count(),
    }
}


const DICTIONARY_FORMAT: &str = "powermove-history-dictionary";

fn forbidden(key: &JsString) -> bool {
    matches!(
        key.as_str(),
        Some("__proto__" | "prototype" | "constructor")
    )
}

/// `validPatches` for one path: string parts other than the prototype keys,
/// or safe non-negative integers.
fn valid_path(path: &[PathPart]) -> bool {
    path.iter().all(|part| match part {
        PathPart::Key(k) => !forbidden(k),
        PathPart::Index(n) => n.fract() == 0.0 && *n >= 0.0 && *n <= 9_007_199_254_740_991.0,
    })
}

/// `isHistoryRecordArrayPath`.
fn is_record_array_path(path: &[Value]) -> bool {
    matches!(
        path.last().and_then(Value::as_str),
        Some("layers" | "edits")
    ) && (path.len() == 1
        || path.len() == 3
            && path[0].as_str() == Some("comps")
            && path[1].as_str().is_some_and(|s| !s.is_empty()))
}

/// `unpackHistory`. `None` when the dictionary is malformed.
pub(crate) fn unpack(value: &Value) -> Option<Value> {
    let Some(map) = value.as_object() else {
        return Some(value.clone());
    };
    if map.get("format").and_then(Value::as_str) != Some(DICTIONARY_FORMAT) {
        return Some(value.clone());
    }
    if map.get("version") != Some(&Value::Number(1.0)) {
        return None;
    }
    let records = map.get("records")?.as_array()?;
    let history = map.get("history")?.as_object()?;
    let entries = history.get("entries")?.as_array()?;
    let new_entries = entries
        .iter()
        .map(|entry| unpack_entry(entry.clone(), |i| records.get(i).cloned()))
        .collect::<Option<Vec<_>>>()?;
    let mut out = history.clone();
    out.insert("entries", Value::Array(new_entries));
    Some(Value::Object(out))
}

fn unpack_entry(mut entry: Value, record: impl Fn(usize) -> Option<Value>) -> Option<Value> {
    let unpack_patch = |item: &Value| -> Option<Value> {
        let item = item.as_object()?;
        let patch = item.get("patch")?.as_object()?;
        let Some(refs) = item.get("refs") else {
            return Some(Value::Object(patch.clone()));
        };
        let path = patch.get("path")?.as_array()?;
        if !is_record_array_path(path) || patch.get("exists") != Some(&Value::Bool(true)) {
            return None;
        }
        let values: Option<Vec<Value>> = refs
            .as_array()?
            .iter()
            .map(|r| {
                let n = r.as_f64()?;
                (n.fract() == 0.0 && n >= 0.0).then_some(())?;
                record(n as usize)
            })
            .collect();
        let mut out = patch.clone();
        out.insert("value", Value::Array(values?));
        Some(Value::Object(out))
    };
    let fields = entry.as_object_mut()?;
    for side in ["forward", "backward"] {
        let list: Option<Vec<Value>> = fields
            .get(side)?
            .as_array()?
            .iter()
            .map(unpack_patch)
            .collect();
        fields.insert(side, Value::Array(list?));
    }
    Some(entry)
}

impl History {
    /// `PM.hist.import(saved)`: the envelope's `history` member. `None` for
    /// anything the old app would also refuse (not version 1, too many
    /// entries, a bad index, an invalid patch). Histories saved before
    /// compositions (`paths` other than `"composition"`) are canonicalized
    /// against `open_comp`, as the old app did.
    pub fn from_saved(saved: &Value, open_comp: Option<&str>) -> Option<History> {
        History::import(saved, open_comp).ok()
    }

    /// [`from_saved`](Self::from_saved) with the reason for a refusal
    /// (generic wording; never quotes the history's content).
    pub fn import(saved: &Value, open_comp: Option<&str>) -> Result<History, String> {
        // Plain histories can be read in place. `unpack` clones its input;
        // doing that here used to copy a complete large JSON tree on open.
        let unpacked;
        let source = if saved.get("format").and_then(Value::as_str) == Some(DICTIONARY_FORMAT) {
            unpacked = unpack(saved).ok_or("invalid history dictionary")?;
            &unpacked
        } else {
            saved
        };
        let map = source.as_object().ok_or("history is not an object")?;
        let entries = map
            .get("entries")
            .and_then(Value::as_array)
            .map(Vec::as_slice);
        let import = SavedImport::new(map, entries.map(<[Value]>::len))?;
        let entries = entries.expect("validated entries");
        let parsed =
            pm_model::parallel::map(entries.len(), |i| import.entry(&entries[i], open_comp));
        Self::assemble_saved(import.cursor, parsed)
    }

    /// Import and retain a validated history with one decoded entry at a
    /// time. The retained copy includes unknown fields and rejected entries.
    pub(crate) fn from_saved_json(
        raw: JsonSlice<'_>,
        open_comp: Option<&str>,
    ) -> (CompactJson, Option<Self>) {
        let Some(members) = raw.members() else {
            return (CompactJson::retained_slice(raw), None);
        };
        let mut members: SavedMembers<'_> = members.into_iter().collect();
        let format = members
            .get(&JsString::from("format"))
            .copied()
            .map(JsonSlice::parse);
        if format.as_ref().and_then(Value::as_str) != Some(DICTIONARY_FORMAT) {
            return load_saved_entries(members, open_comp, SavedEntries::Plain, Vec::new());
        }

        let records = take_array(&mut members, "records");
        let nested = take_object(&mut members, "history");
        let dictionary_valid = members
            .get(&JsString::from("version"))
            .map(|value| value.parse())
            == Some(Value::Number(1.0));
        let mut parts = Vec::new();
        if let Some(records) = &records {
            let stored = pm_model::parallel::map(records.len(), |i| {
                CompactJson::retained_slice(records[i])
            });
            parts.push(("records".into(), CompactJson::array(stored)));
        }
        let imported = nested.and_then(|nested| {
            let source = records
                .as_deref()
                .filter(|_| dictionary_valid)
                .map_or(SavedEntries::RetainOnly, SavedEntries::Dictionary);
            let (stored, imported) = load_saved_entries(nested, open_comp, source, Vec::new());
            parts.push(("history".into(), stored));
            imported
        });
        let (retained, _) = load_saved_entries(members, open_comp, SavedEntries::RetainOnly, parts);
        (retained, imported)
    }

    fn assemble_saved(
        cursor: usize,
        parsed: impl IntoIterator<Item = Result<ImportedEntry, String>>,
    ) -> Result<Self, String> {
        let mut history = History::new();
        for entry in parsed {
            let (label, forward, backward, bytes, fonts) = entry?;
            history.entries.push(HistoryRecord {
                id: next_token(),
                label,
                origin: Origin::Interface,
                forward,
                inverse: backward,
                saved: None,
                revision: 0,
                bytes,
                external: None,
                selection: None,
                document_selection: None,
                fonts,
                digest: Default::default(),
                assets: Default::default(),
                saved_text: Default::default(),
                packed_text: Default::default(),
            });
            history.total_bytes += bytes;
        }
        history.cursor = cursor;
        // Reopening under a smaller budget drops distant redo first.
        while history.total_bytes > history.max_bytes && history.entries.len() > history.cursor {
            let removed = history.entries.pop().expect("non-empty");
            history.total_bytes -= removed.bytes;
        }
        history.trim();
        Ok(history)
    }
}

type ImportedEntry = (String, StoredOps, StoredOps, usize, Option<Arc<FontStep>>);
type SavedMembers<'a> = BTreeMap<JsString, JsonSlice<'a>>;

struct SavedImport {
    cursor: usize,
    root_relative: bool,
}

impl SavedImport {
    fn new(metadata: &Map, count: Option<usize>) -> Result<Self, String> {
        if metadata.get("version") != Some(&Value::Number(1.0)) {
            return Err("history version is not 1".into());
        }
        let count = count.ok_or("history has no entries list")?;
        if count > MAX_ENTRIES {
            return Err(format!("history has more than {MAX_ENTRIES} entries"));
        }
        let index = metadata
            .get("index")
            .and_then(Value::as_f64)
            .ok_or("history has no index")?;
        if index.fract() != 0.0 || index < -1.0 || index >= count as f64 {
            return Err("history index is out of range".into());
        }
        Ok(Self {
            cursor: (index + 1.0) as usize,
            root_relative: metadata.get("paths").and_then(Value::as_str) != Some("composition"),
        })
    }

    fn entry(&self, entry: &Value, open_comp: Option<&str>) -> Result<ImportedEntry, String> {
        import_entry(entry, self.root_relative, open_comp)
    }
}

fn take_array<'a>(members: &mut SavedMembers<'a>, key: &str) -> Option<Vec<JsonSlice<'a>>> {
    let key = JsString::from(key);
    let items = members.get(&key)?.items()?;
    members.remove(&key);
    Some(items)
}

fn take_object<'a>(members: &mut SavedMembers<'a>, key: &str) -> Option<SavedMembers<'a>> {
    let key = JsString::from(key);
    let object = members.get(&key)?.members()?;
    members.remove(&key);
    Some(object.into_iter().collect())
}

enum SavedEntries<'a> {
    Plain,
    Dictionary(&'a [JsonSlice<'a>]),
    RetainOnly,
}

fn load_saved_entries(
    mut members: SavedMembers<'_>,
    open_comp: Option<&str>,
    source: SavedEntries<'_>,
    mut parts: Vec<(JsString, CompactJson)>,
) -> (CompactJson, Option<History>) {
    let entries = take_array(&mut members, "entries");
    let mut metadata = Map::new();
    for (key, value) in members {
        metadata.insert(key, value.parse());
    }
    let import = if matches!(source, SavedEntries::RetainOnly) {
        None
    } else {
        SavedImport::new(&metadata, entries.as_ref().map(Vec::len)).ok()
    };
    let mut retained = CompactJson::new(&Value::Object(metadata));
    let mut history = None;
    if let Some(entries) = entries {
        let (compact, imported) = pm_model::parallel::join(
            || {
                pm_model::parallel::map(entries.len(), |i| {
                    CompactJson::retained_slice(entries[i])
                })
            },
            || {
                let import = import?;
                let parsed = pm_model::parallel::map(entries.len(), |i| {
                    let entry = entries[i].parse();
                    match source {
                        SavedEntries::Plain => import.entry(&entry, open_comp),
                        SavedEntries::Dictionary(records) => {
                            unpack_entry(entry, |idx| records.get(idx).map(|r| r.parse()))
                                .ok_or_else(|| "invalid history dictionary".into())
                                .and_then(|entry| import.entry(&entry, open_comp))
                        }
                        SavedEntries::RetainOnly => {
                            unreachable!("history is retained without import")
                        }
                    }
                });
                History::assemble_saved(import.cursor, parsed).ok()
            },
        );
        parts.push(("entries".into(), CompactJson::array(compact)));
        history = imported;
    }
    if !parts.is_empty() {
        retained.attach(parts);
    }
    (retained, history)
}

/// How many entries `History::import` keeps of a saved history with these
/// imported record sizes and `applied` applied: the same budget steps as
/// import (distant redo first, then the oldest), on sizes alone.
pub(crate) fn import_kept(bytes: &[usize], applied: usize) -> usize {
    let (max_entries, max_bytes) = (MAX_ENTRIES, DEFAULT_MAX_BYTES);
    let mut len = bytes.len();
    let mut total: usize = bytes.iter().sum();
    while total > max_bytes && len > applied {
        len -= 1;
        total -= bytes[len];
    }
    let mut first = 0;
    while len - first > max_entries || total > max_bytes && len - first > 1 {
        total -= bytes[first];
        first += 1;
    }
    len - first
}

/// One saved history entry: its label, forward and backward operations
/// (canonicalized against `open_comp` when saved before compositions), and
/// their bytes.
/// The asset records a saved patch at `path` restores, as opening reads
/// them: an Undo or Redo of an edit made before (a v1 project's history)
/// never brings a v1 video asset back without its v1 video reading
/// (`videoColor`, `project_io::adopt_electron_asset`). `None` when the
/// patch holds no asset record.
fn restored_assets(path: &[PathPart], value: &Value) -> Option<Value> {
    let key = |part: &PathPart, name: &str| matches!(part, PathPart::Key(k) if k == name);
    // Only these paths hold asset records; nothing else is copied.
    let shape = match path {
        [] => 0,
        [assets] if key(assets, "assets") => 1,
        [assets, _] if key(assets, "assets") => 2,
        _ => return None,
    };
    let mut value = value.clone();
    match shape {
        0 => crate::project_io::adopt_electron_rendering(&mut value, false),
        1 => {
            for (_, asset) in value.as_object_mut()?.iter_mut() {
                crate::project_io::adopt_electron_asset(asset, false);
            }
        }
        _ => crate::project_io::adopt_electron_asset(&mut value, false),
    }
    Some(value)
}

/// The canonical text `History::import` stores for one side of a saved
/// entry with composition paths (no exact numbers to keep).
fn entry_operations_text(e: &Map, side: &str) -> Result<String, String> {
    let items = e
        .get(side)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("a history entry has no {side} list"))?;
    let mut text = String::from("[");
    for (i, item) in items.iter().enumerate() {
        let source = item
            .as_object()
            .ok_or_else(|| format!("a {side} patch is malformed"))?;
        let mut shape = Map::new();
        for (key, value) in source.iter() {
            shape.insert(
                key.clone(),
                if key.as_str() == Some("value") {
                    Value::Null
                } else {
                    value.clone()
                },
            );
        }
        let op = Op::from_value(&Value::Object(shape))
            .map_err(|_| format!("a {side} patch is malformed"))?;
        if !valid_path(op.path()) {
            return Err(format!("a {side} patch has an invalid path"));
        }
        let restored = source
            .get("value")
            .and_then(|v| restored_assets(op.path(), v));
        let normalized = op.to_value();
        let mut members: Vec<_> = normalized.as_object().unwrap().iter().collect();
        members.sort_by_key(|(a, _)| *a);
        if i > 0 {
            text.push(',');
        }
        text.push('{');
        for (j, (key, value)) in members.into_iter().enumerate() {
            if j > 0 {
                text.push(',');
            }
            pm_model::json::write_canonical(&Value::String(key.clone()), &mut text);
            text.push(':');
            let value = if key.as_str() == Some("value") {
                restored.as_ref().or(source.get("value")).unwrap_or(value)
            } else {
                value
            };
            pm_model::json::write_canonical(value, &mut text);
        }
        text.push('}');
    }
    text.push(']');
    Ok(text)
}

/// The byte size `History::import` measures for a saved entry, without
/// keeping (or compressing) what it would store.
fn import_entry_bytes(entry: &Value, open_comp: Option<&str>) -> Result<usize, String> {
    let e = entry
        .as_object()
        .ok_or("a history entry is not an object")?;
    e.get("label")
        .and_then(Value::as_str)
        .ok_or("a history entry has no label")?;
    if needs_exact(entry) {
        return import_entry(entry, false, open_comp).map(|(_, _, _, bytes, _)| bytes);
    }
    Ok(entry_operations_text(e, "forward")?.len() + entry_operations_text(e, "backward")?.len())
}

fn import_entry(
    entry: &Value,
    root_relative: bool,
    open_comp: Option<&str>,
) -> Result<ImportedEntry, String> {
    let e = entry
        .as_object()
        .ok_or("a history entry is not an object")?;
    let label = e
        .get("label")
        .and_then(Value::as_str)
        .ok_or("a history entry has no label")?
        .to_owned();
    let fonts = e.get("fonts").map(|f| Arc::new(FontStep::from_value(f)));
    if !root_relative && !needs_exact(entry) {
        let operations = |side: &str| -> Result<StoredOps, String> {
            Ok(StoredOps(CompactJson::text(entry_operations_text(
                e, side,
            )?)))
        };
        let (forward, backward) = (operations("forward")?, operations("backward")?);
        let bytes = forward.0.len + backward.0.len;
        return Ok((label, forward, backward, bytes, fonts));
    }
    let operations = |side: &str| -> Result<Vec<Op>, String> {
        e.get(side)
            .and_then(Value::as_array)
            .ok_or_else(|| format!("a history entry has no {side} list"))?
            .iter()
            .map(|p| {
                let op = Op::from_value(p).map_err(|_| format!("a {side} patch is malformed"))?;
                if valid_path(op.path()) {
                    Ok(op)
                } else {
                    Err(format!("a {side} patch has an invalid path"))
                }
            })
            .collect()
    };
    let (mut forward, mut backward) = (operations("forward")?, operations("backward")?);
    if root_relative {
        let leaves = |ops: &[Op]| {
            ops.iter()
                .map(|op| match op {
                    Op::Leaf(patch) => Ok(patch.clone()),
                    _ => Err("a history entry needs its composition paths"),
                })
                .collect::<Result<Vec<_>, _>>()
        };
        let (f, b) = canonicalize_patches(&leaves(&forward)?, &leaves(&backward)?, open_comp);
        forward = f.into_iter().map(Op::Leaf).collect();
        backward = b.into_iter().map(Op::Leaf).collect();
    }
    for op in forward.iter_mut().chain(backward.iter_mut()) {
        if let Op::Leaf(patch) = op
            && let Some(value) = patch.value.as_ref()
            && let Some(restored) = restored_assets(&patch.path, value)
        {
            patch.value = Some(restored);
        }
    }
    let forward = StoredOps::from(forward);
    let backward = StoredOps::from(backward);
    let bytes = forward.0.len + backward.0.len;
    Ok((label, forward, backward, bytes, fonts))
}

impl HistorySnapshot {
    /// `PM.hist.export()`: `{ version: 1, paths: "composition", index,
    /// entries: [{ label, forward, backward }] }`.
    pub fn to_saved(&self) -> Value {
        let mut out = Map::new();
        out.insert("version", Value::Number(1.0));
        out.insert("paths", Value::from("composition"));
        // Document entries only; the index counts applied document entries
        // (`export()` filtered closure entries the same way).
        let applied = self.records[..self.cursor]
            .iter()
            .filter(|r| r.is_document())
            .count();
        out.insert("index", Value::Number(applied as f64 - 1.0));
        let entries = self
            .records
            .iter()
            .filter(|r| r.is_document())
            .map(|r| {
                let list = |p: Vec<Patch>| Value::Array(p.iter().map(Patch::to_value).collect());
                let (forward, backward) = match r.saved_form() {
                    Some((forward, backward)) => (list(forward), list(backward)),
                    None => (r.forward.value(), r.inverse.value()),
                };
                let mut e = Map::new();
                e.insert("label", Value::from(r.label.as_str()));
                e.insert("forward", forward);
                e.insert("backward", backward);
                if let Some(fonts) = &r.fonts {
                    e.insert("fonts", fonts.to_value());
                }
                Value::Object(e)
            })
            .collect();
        out.insert("entries", Value::Array(entries));
        Value::Object(out)
    }

    pub fn records(&self) -> &[HistoryRecord] {
        &self.records
    }

    /// Writes exactly `write_canonical(&self.to_saved())`, each step from
    /// the entry text it made once ([`HistoryRecord::saved_text`]) rather
    /// than rebuilding the whole history as values on every save.
    pub fn write_saved<S: pm_model::json::write::Sink>(&self, sink: &mut S) {
        use pm_model::json::write::write_canonical;
        let applied = self.records[..self.cursor]
            .iter()
            .filter(|r| r.is_document())
            .count();
        // Keys in canonical order: entries, index, paths, version.
        sink.push_str("{\"entries\":[");
        for (i, r) in self.records.iter().filter(|r| r.is_document()).enumerate() {
            if i > 0 {
                sink.push_str(",");
            }
            sink.push_str(&r.saved_text().text());
            sink.push_str(",\"label\":");
            write_canonical(&Value::from(r.label.as_str()), sink);
            sink.push_str("}");
        }
        sink.push_str("],\"index\":");
        write_canonical(&Value::Number(applied as f64 - 1.0), sink);
        sink.push_str(",\"paths\":");
        write_canonical(&Value::from("composition"), sink);
        sink.push_str(",\"version\":");
        write_canonical(&Value::Number(1.0), sink);
        sink.push_str("}");
    }

    /// Writes exactly `write_canonical(&self.to_saved_packed())`: the packed
    /// history form the old app's library used, which every reader of the
    /// file reads (`unpackHistory`, `History::import`). Each distinct item of
    /// a layer or edit-log array is written once, in the order `pack` meets
    /// it, from the text each step made once ([`HistoryRecord::packed_text`]).
    pub fn write_saved_packed<S: pm_model::json::write::Sink>(&self, sink: &mut S) {
        use pm_model::json::write::write_canonical;
        let documents: Vec<&HistoryRecord> =
            self.records.iter().filter(|r| r.is_document()).collect();
        // `pack` keeps the plain form when nothing is packable.
        if !documents.iter().any(|r| r.packed_text().has_records()) {
            return self.write_saved(sink);
        }
        let applied = self.records[..self.cursor]
            .iter()
            .filter(|r| r.is_document())
            .count();
        let mut ids: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
        let mut records: Vec<String> = Vec::new();
        let number = |n: usize, sink: &mut S| write_canonical(&Value::Number(n as f64), sink);
        // Keys in canonical order: format, history (entries, index, paths,
        // version), records, version.
        sink.push_str("{\"format\":");
        write_canonical(&Value::from(DICTIONARY_FORMAT), sink);
        sink.push_str(",\"history\":{\"entries\":[");
        for (i, r) in documents.iter().enumerate() {
            let packed = r.packed_text();
            let text = packed.text();
            // Ids are given forward first, then backward (`pack`'s order);
            // an entry writes backward first (canonical key order).
            let mut refs: [Vec<Vec<usize>>; 2] = [Vec::new(), Vec::new()];
            for (side, pieces) in packed.sides.iter().enumerate() {
                for piece in pieces {
                    if let PackedPiece::Records { items, .. } = piece {
                        let ids_of = items
                            .iter()
                            .map(|range| {
                                let item = &text[range.clone()];
                                match ids.get(item) {
                                    Some(id) => *id,
                                    None => {
                                        let id = records.len();
                                        records.push(item.to_owned());
                                        ids.insert(item.to_owned(), id);
                                        id
                                    }
                                }
                            })
                            .collect();
                        refs[side].push(ids_of);
                    }
                }
            }
            if i > 0 {
                sink.push_str(",");
            }
            for (n, (key, side)) in [("backward", 1), ("forward", 0)].into_iter().enumerate() {
                sink.push_str(if n == 0 { "{\"" } else { ",\"" });
                sink.push_str(key);
                sink.push_str("\":[");
                let mut refs = refs[side].iter();
                for (j, piece) in packed.sides[side].iter().enumerate() {
                    if j > 0 {
                        sink.push_str(",");
                    }
                    match piece {
                        PackedPiece::Whole(range) => {
                            sink.push_str("{\"patch\":");
                            sink.push_str(&text[range.clone()]);
                            sink.push_str("}");
                        }
                        PackedPiece::Records { meta, .. } => {
                            sink.push_str("{\"patch\":");
                            sink.push_str(&text[meta.clone()]);
                            sink.push_str(",\"refs\":[");
                            for (k, id) in refs.next().expect("refs").iter().enumerate() {
                                if k > 0 {
                                    sink.push_str(",");
                                }
                                number(*id, sink);
                            }
                            sink.push_str("]}");
                        }
                    }
                }
                sink.push_str("]");
                if n == 0 {
                    sink.push_str(&r.fonts_text());
                }
            }
            sink.push_str(",\"label\":");
            write_canonical(&Value::from(r.label.as_str()), sink);
            sink.push_str("}");
        }
        sink.push_str("],\"index\":");
        write_canonical(&Value::Number(applied as f64 - 1.0), sink);
        sink.push_str(",\"paths\":");
        write_canonical(&Value::from("composition"), sink);
        sink.push_str(",\"version\":");
        write_canonical(&Value::Number(1.0), sink);
        sink.push_str("},\"records\":[");
        for (i, item) in records.iter().enumerate() {
            if i > 0 {
                sink.push_str(",");
            }
            sink.push_str(item);
        }
        sink.push_str("],\"version\":");
        write_canonical(&Value::Number(1.0), sink);
        sink.push_str("}");
    }

    /// The document records in order, the base state's token and how many
    /// are applied: the states the file guard reconstructs. `None` when a
    /// realm's step is on the stack: it changes the document outside the
    /// saved history, so the states around it are not what replaying the
    /// saved steps makes.
    pub(crate) fn guard_chain(&self) -> Option<(Vec<&HistoryRecord>, u64, usize)> {
        if self.records.iter().any(|r| r.external.is_some()) {
            return None;
        }
        let documents: Vec<&HistoryRecord> =
            self.records.iter().filter(|r| r.is_document()).collect();
        let applied = self.records[..self.cursor]
            .iter()
            .filter(|r| r.is_document())
            .count();
        Some((documents, self.base_token, applied))
    }
    pub(crate) fn guard_states(&self) -> &GuardStates {
        &self.guard_states
    }

    /// `packHistory(export())`: the dictionary form `projectHistory.<id>`
    /// stores. Equal layer/edit records are stored once (the old packer
    /// shared them by object identity after interning by content; equal
    /// content gives the same dictionary). Returns the plain form when
    /// nothing is packable, as the old packer did.
    pub fn to_saved_packed(&self) -> Value {
        pack(self.to_saved())
    }
}

/// A patch `pack` stores as references into its records table: one that
/// sets a whole layer or edit-log array.
fn record_array_patch(patch: &Value) -> bool {
    patch.as_object().is_some_and(|p| {
        p.get("exists") == Some(&Value::Bool(true))
            && p.get("path")
                .and_then(Value::as_array)
                .is_some_and(|path| is_record_array_path(path))
            && p.get("value").and_then(Value::as_array).is_some()
    })
}

/// `packHistory`.
pub fn pack(saved: Value) -> Value {
    use std::collections::HashMap;
    let Some(map) = saved.as_object() else {
        return saved;
    };
    let Some(entries) = map.get("entries").and_then(Value::as_array) else {
        return saved;
    };
    let mut records: Vec<Value> = Vec::new();
    let mut ids: HashMap<String, usize> = HashMap::new();
    let mut pack_patch = |patch: &Value| -> Value {
        let mut out = Map::new();
        if !record_array_patch(patch) {
            out.insert("patch", patch.clone());
            return Value::Object(out);
        }
        let mut meta = patch.as_object().expect("checked").clone();
        let values = meta.remove("value").expect("checked");
        let refs = values
            .as_array()
            .expect("checked")
            .iter()
            .map(|item| {
                let key = pm_model::json::to_canonical_string(item);
                let n = *ids.entry(key).or_insert_with(|| {
                    records.push(item.clone());
                    records.len() - 1
                });
                Value::Number(n as f64)
            })
            .collect();
        out.insert("patch", Value::Object(meta));
        out.insert("refs", Value::Array(refs));
        Value::Object(out)
    };
    let mut packed_entries = Vec::with_capacity(entries.len());
    for entry in entries {
        let Some(e) = entry.as_object() else {
            return saved;
        };
        let mut e = e.clone();
        for side in ["forward", "backward"] {
            let Some(list) = e.get(side).and_then(Value::as_array) else {
                return saved;
            };
            let list: Vec<Value> = list.iter().map(&mut pack_patch).collect();
            e.insert(side, Value::Array(list));
        }
        packed_entries.push(Value::Object(e));
    }
    if records.is_empty() {
        return saved;
    }
    let mut history = map.clone();
    history.insert("entries", Value::Array(packed_entries));
    let mut out = Map::new();
    out.insert("format", Value::from(DICTIONARY_FORMAT));
    out.insert("version", Value::Number(1.0));
    out.insert("records", Value::Array(records));
    out.insert("history", Value::Object(history));
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pm_model::json::parse;

    #[test]
    fn dropping_pending_history_skips_decode() {
        use pm_model::container::{ReadOptions, read_container_with_history};
        let header = br#"{"document":{"proj":{},"history":{"version":1,"entries":[],"index":-1}},"media":[]}"#;
        let mut bytes = b"PMV3\n".to_vec();
        bytes.extend_from_slice(&(header.len() as u32).to_le_bytes());
        bytes.extend_from_slice(header);
        let (_, raw) = read_container_with_history(&bytes, ReadOptions { verify_media: false }).unwrap();
        let (waiting, parked) = std::sync::mpsc::channel();
        let pending = PendingHistory::spawn_inner(raw.unwrap(), None, Some(waiting));
        parked.recv().unwrap();
        // The worker signals under the gate lock. Acquiring it here proves
        // the worker has released it in the condition variable wait.
        drop(pending.0.gate.0.lock().unwrap());
        let worker = pending.0.handle.lock().unwrap().take().unwrap();
        drop(pending);
        let (retained, history) = worker.join().unwrap();
        assert_eq!(retained.value(), Value::Null);
        assert!(history.is_none());
    }

    #[test]
    fn import_keeps_v1_history_with_100_mib_of_undo_and_redo() {
        let bytes = [1024 * 1024; 100];
        assert_eq!(import_kept(&bytes, 80), bytes.len());
    }

    /// Stored operations say whether they may hold a media record, so an
    /// open's scan for media decodes only those (PM-384, open time).
    #[test]
    fn stored_operations_that_name_no_media_key_are_passed_over() {
        let leaf = |value: &str| {
            StoredOps::from(vec![Op::Leaf(pm_model::patch::Patch {
                path: vec![PathPart::Key("assets".into()), PathPart::Key("a".into())],
                exists: true,
                value: Some(parse(value).unwrap()),
            })])
        };
        assert!(leaf(r#"{"id":"a","storageKey":"store:a"}"#).may_name_media());
        assert!(leaf(r#"{"id":"a","fingerprint":"v2:9:x"}"#).may_name_media());
        assert!(!leaf(r#"{"id":"a","kind":"image","name":"a.png"}"#).may_name_media());
        // A value that merely says the word is still looked at.
        assert!(leaf(r#"{"id":"a","name":"storageKey"}"#).may_name_media());
    }

    /// A v1 project's history whose last edit deleted a v1 video asset: an
    /// Undo restores the asset as opening reads it, with the v1 video
    /// reading (`videoColor`), in both saved path forms, and Redo/Undo keep
    /// it; an asset a native import made (`timing`) comes back untouched.
    #[test]
    fn an_undo_restores_a_v1_video_asset_with_its_v1_reading() {
        let project = parse(
            r##"{"id":"P","compId":"C","compName":"Main","w":64,"h":36,"fps":30,"dur":2,
            "bg":"#000000","layers":[],"comps":{},"assets":{"still":{"id":"still","kind":"image"}}}"##,
        )
        .unwrap();
        let asset = |id: &str, timing: bool| {
            let timing = if timing { r#","timing":2"# } else { "" };
            format!(r#"{{"id":"{id}","kind":"video","name":"{id}.mov","dur":4{timing}}}"#)
        };
        for paths in [r#""paths":[]"#, r#""paths":"composition""#] {
            let saved = parse(&format!(
                r#"{{"version":1,{paths},"index":0,"entries":[{{"label":"Delete Media",
                "forward":[{{"path":["assets","v1"],"exists":false}},{{"path":["assets","new"],"exists":false}}],
                "backward":[{{"path":["assets","v1"],"exists":true,"value":{}}},
                            {{"path":["assets","new"],"exists":true,"value":{}}}]}}]}}"#,
                asset("v1", false),
                asset("new", true),
            ))
            .unwrap();
            let history = History::import(&saved, Some("C")).unwrap();
            let mut store = crate::DocumentStore::adopt(
                pm_model::Document::new(Some(crate::model::to_canonical(project.clone())), 1),
                history,
            );
            let reading = |store: &crate::DocumentStore, id: &str| {
                let doc = store.snapshot().document.to_value().unwrap();
                doc.get("assets").and_then(|a| a.get(id)).map(|a| {
                    a.get("videoColor")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
            };
            store.undo().unwrap();
            assert_eq!(
                reading(&store, "v1"),
                Some(Some("electron".into())),
                "{paths}"
            );
            assert_eq!(reading(&store, "new"), Some(None), "{paths}");
            store.redo().unwrap();
            assert_eq!(reading(&store, "v1"), None);
            store.undo().unwrap();
            assert_eq!(
                reading(&store, "v1"),
                Some(Some("electron".into())),
                "{paths}"
            );
        }
    }

    fn record(h: &mut History, label: &str) -> u64 {
        let p = Patch::set(vec![PathPart::from("x")], Value::Number(1.0));
        h.push(
            label.into(),
            Origin::Interface,
            vec![Op::Leaf(p.clone())],
            vec![Op::Leaf(p)],
            None,
            1,
        )
    }

    #[test]
    fn compact_records_replay_squash_trim_and_save_identically() {
        let mut h = History::new();
        let mark = h.mark();
        for i in 1..=4 {
            let patch = |n| {
                Op::Leaf(Patch {
                    path: vec![PathPart::Key("x".into())],
                    exists: true,
                    value: Some(Value::Number(n as f64)),
                })
            };
            h.push(
                format!("Step {i}"),
                Origin::Interface,
                vec![patch(i)],
                vec![patch(i - 1)],
                None,
                i as u64,
            );
        }
        let saved = h.snapshot().to_saved();
        let identity = h.identity();
        let mut h = History::import(&saved, None).unwrap();
        assert_eq!(identity, h.identity());
        assert_eq!(
            pm_model::json::to_canonical_string(&saved),
            pm_model::json::to_canonical_string(&h.snapshot().to_saved())
        );
        let mut doc = pm_model::Document::new(Some(parse(r#"{"x":4}"#).unwrap()), 1);
        for expected in (0..4).rev() {
            doc.apply_ops_at(&h.peek_undo().unwrap().inverse.to_vec(), doc.revision() + 1)
                .unwrap();
            h.mark_undone();
            assert_eq!(
                doc.root().unwrap().to_value().get("x"),
                Some(&Value::Number(expected as f64))
            );
        }
        for expected in 1..=4 {
            doc.apply_ops_at(&h.peek_redo().unwrap().forward.to_vec(), doc.revision() + 1)
                .unwrap();
            h.mark_redone();
            assert_eq!(
                doc.root().unwrap().to_value().get("x"),
                Some(&Value::Number(expected as f64))
            );
        }
        h.squash_since(&mark, "Combined", None).unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h.peek_undo().unwrap().inverse.len(), 4);
        let roundtrip = History::import(&h.snapshot().to_saved_packed(), None).unwrap();
        assert_eq!(h.identity(), roundtrip.identity());
        h.set_max_bytes(0);
        assert_eq!(h.len(), 1, "latest oversized edit stays");
    }

    #[test]
    fn compact_operations_preserve_runtime_number_bits() {
        for number in [-0.0, f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
            let ops = StoredOps::from(vec![Op::Leaf(Patch {
                path: vec![],
                exists: true,
                value: Some(Value::Number(number)),
            })]);
            let Op::Leaf(patch) = ops.to_vec().remove(0) else {
                panic!()
            };
            assert_eq!(
                patch.value.unwrap().as_f64().unwrap().to_bits(),
                number.to_bits()
            );
        }
    }

    #[test]
    fn push_discards_redo_and_tokens_follow_the_cursor() {
        let mut h = History::new();
        let base = h.state_token();
        let a = record(&mut h, "a");
        let b = record(&mut h, "b");
        assert_eq!(h.state_token(), b);
        h.mark_undone();
        assert_eq!(h.state_token(), a);
        h.mark_undone();
        assert_eq!(h.state_token(), base);
        h.mark_redone();
        let c = record(&mut h, "c");
        assert_eq!(h.labels(), ["a", "c"]);
        assert_eq!(h.state_token(), c);
    }

    #[test]
    fn trimming_the_bottom_moves_the_base_token() {
        let mut h = History::with_limits(2, usize::MAX);
        let a = record(&mut h, "a");
        record(&mut h, "b");
        record(&mut h, "c");
        assert_eq!(h.labels(), ["b", "c"]);
        h.mark_undone();
        h.mark_undone();
        // Undoing everything that is left reaches the state after `a`.
        assert_eq!(h.state_token(), a);
    }

    #[test]
    fn byte_budget_drops_redo_first() {
        let mut h = History::new();
        record(&mut h, "a");
        record(&mut h, "b");
        record(&mut h, "c");
        h.mark_undone();
        let one = h.records()[0].bytes;
        h.set_max_bytes(one * 2);
        assert_eq!(h.labels(), ["a", "b"]);
        assert_eq!(h.applied(), 2);
        h.set_max_bytes(one);
        assert_eq!(h.labels(), ["b"]);
    }

    #[test]
    fn imports_and_exports_the_old_format() {
        let text = r#"{"entries":[{"backward":[{"exists":true,"path":["comps","C1","layers",0,"name"],"value":"a"}],"forward":[{"exists":true,"path":["comps","C1","layers",0,"name"],"value":"b"}],"label":"Rename Layer"}],"index":0,"paths":"composition","version":1}"#;
        let saved = parse(text).unwrap();
        let h = History::from_saved(&saved, Some("C1")).unwrap();
        assert_eq!(h.labels(), ["Rename Layer"]);
        assert_eq!(h.applied(), 1);
        assert_eq!(
            pm_model::json::to_canonical_string(&h.snapshot().to_saved()),
            text
        );
    }

    /// Entries parse on several threads but become records in their saved
    /// order, and a refusal names the first bad entry, as one by one.
    #[test]
    fn many_entries_import_in_order_and_refuse_at_the_first_bad_one() {
        let entry = |i: usize| {
            format!(
                r#"{{"backward":[{{"exists":true,"path":["comps","C1","layers",0,"name"],"value":"a{i}"}}],"forward":[{{"exists":true,"path":["comps","C1","layers",0,"name"],"value":"b{i}"}}],"label":"Step {i}"}}"#
            )
        };
        let entries: Vec<String> = (0..64).map(entry).collect();
        let text = format!(
            r#"{{"entries":[{}],"index":63,"paths":"composition","version":1}}"#,
            entries.join(",")
        );
        let h = History::from_saved(&parse(&text).unwrap(), Some("C1")).unwrap();
        let labels: Vec<String> = (0..64).map(|i| format!("Step {i}")).collect();
        assert_eq!(h.labels(), labels);
        assert!(h.records().windows(2).all(|w| w[0].id < w[1].id));
        assert_eq!(
            pm_model::json::to_canonical_string(&h.snapshot().to_saved()),
            text
        );
        let mut bad = entries.clone();
        bad[40] = r#"{"label":"x","forward":[{"path":[1.5],"exists":true}],"backward":[]}"#.into();
        bad[50] = r#"{"label":3,"forward":[],"backward":[]}"#.into();
        let text = format!(
            r#"{{"entries":[{}],"index":63,"paths":"composition","version":1}}"#,
            bad.join(",")
        );
        assert_eq!(
            History::import(&parse(&text).unwrap(), Some("C1")).unwrap_err(),
            "a forward patch has an invalid path"
        );
    }

    #[test]
    fn canonicalizes_root_relative_histories() {
        let text = r#"{"entries":[{"backward":[{"exists":true,"path":["layers",0,"name"],"value":"a"}],"forward":[{"exists":true,"path":["layers",0,"name"],"value":"b"}],"label":"x"}],"index":0,"version":1}"#;
        let h = History::from_saved(&parse(text).unwrap(), Some("C1")).unwrap();
        let saved = pm_model::json::to_canonical_string(&h.snapshot().to_saved());
        assert!(
            saved.contains(r#""path":["comps","C1","layers",0,"name"]"#),
            "{saved}"
        );
    }

    #[test]
    fn refuses_what_the_old_app_refused() {
        for text in [
            r#"{"entries":[],"index":0}"#,
            r#"{"entries":[],"index":0,"version":1}"#,
            r#"{"entries":[{"label":"x","forward":[{"path":["__proto__"],"exists":true}],"backward":[]}],"index":0,"version":1}"#,
            r#"{"entries":[{"label":"x","forward":[{"path":[1.5],"exists":true}],"backward":[]}],"index":0,"version":1}"#,
            r#"{"entries":[{"label":3,"forward":[],"backward":[]}],"index":0,"version":1}"#,
        ] {
            assert!(
                History::from_saved(&parse(text).unwrap(), None).is_none(),
                "{text}"
            );
        }
        assert!(
            History::from_saved(
                &parse(r#"{"entries":[],"index":-1,"version":1}"#).unwrap(),
                None
            )
            .is_some()
        );
    }

    #[test]
    fn unpacks_dictionary_histories() {
        let text = r#"{"format":"powermove-history-dictionary","version":1,"records":[{"id":"a"}],"history":{"version":1,"paths":"composition","index":0,"entries":[{"label":"x","forward":[{"patch":{"path":["comps","C1","layers"],"exists":true},"refs":[0]}],"backward":[{"patch":{"path":["comps","C1","layers"],"exists":true,"value":[]}}]}]}}"#;
        let h = History::from_saved(&parse(text).unwrap(), Some("C1")).unwrap();
        let saved = pm_model::json::to_canonical_string(&h.snapshot().to_saved());
        assert!(saved.contains(r#""value":[{"id":"a"}]"#), "{saved}");
    }
}
