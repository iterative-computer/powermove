//! The frozen compiler's source boundary, without esbuild or Node. Each file is
//! transformed on its own; V8 then links the graph with real ES module semantics,
//! so nothing here reimplements scope hoisting. Source text never executes here.
use crate::manifest;
use pm_runtime_v8::{
    RuntimePool, SvelteCompiler, SvelteUnit, module_imports, strip_typescript, wait_until,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

pub const BUNDLE: &str = "powermove:bundle";
pub const STYLES: &str = "powermove:styles";
const STYLE_MODULE: &str = "export const styles = [];
const listeners = new Set();
export function add(css) { styles.push(css); for (const listener of listeners) listener(css); }
export function acquire(listener) {
  for (const css of styles) listener(css);
  listeners.add(listener);
  return () => listeners.delete(listener);
}";
const SUFFIXES: [&str; 7] = [
    ".ts",
    ".tsx",
    ".js",
    ".mjs",
    ".svelte",
    ".svelte.ts",
    ".svelte.js",
];
/// Bump with any change to module transforms; compiled graphs are cached by it.
const COMPILER: &str = "native-1";

/// The modules the realm bundles provide, one per line (`build-app.ts`).
const RUNTIME_MODULES: &str = include_str!(concat!(env!("OUT_DIR"), "/runtime-modules.txt"));

fn runtime_import(specifier: &str, surface: bool) -> bool {
    if surface {
        return specifier == "preact"
            || specifier.starts_with("preact/")
            || specifier.starts_with("powermove/");
    }
    RUNTIME_MODULES.lines().any(|module| module == specifier)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModuleGraph {
    /// Module id (extension-relative path or a `powermove:` module) to ES source.
    pub sources: BTreeMap<String, String>,
    /// Module id to `specifier -> module id`. Runtime targets are `runtime:<name>`.
    pub edges: BTreeMap<String, BTreeMap<String, String>>,
    pub hash: String,
}
impl ModuleGraph {
    pub fn to_json(&self) -> Value {
        json!({"sources":self.sources,"edges":self.edges,"hash":self.hash})
    }
    fn from_json(value: &Value) -> Option<Self> {
        Some(Self {
            sources: serde_json::from_value(value["sources"].clone()).ok()?,
            edges: serde_json::from_value(value["edges"].clone()).ok()?,
            hash: value["hash"].as_str()?.to_owned(),
        })
    }
}

fn hidden(path: &Path) -> bool {
    path.components().any(|c| match c {
        Component::Normal(name) => name.to_string_lossy().starts_with('.'),
        _ => false,
    })
}
fn node_modules(path: &Path) -> bool {
    path.components()
        .any(|c| matches!(c, Component::Normal(n) if n == "node_modules"))
}
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => (),
            other => out.push(other),
        }
    }
    out
}

/// The Svelte compiler, started on first use: a load whose extensions are all
/// in the compile cache never starts or closes its realm.
pub struct LazySvelte<'a> {
    pool: &'a RuntimePool,
    made: std::cell::OnceCell<Result<SvelteCompiler, String>>,
    /// Set when the host closes: a compiler still waiting its turn for heap
    /// stops waiting.
    stop: Option<&'a std::sync::atomic::AtomicBool>,
    /// How long one compile may take once the compiler has its heap.
    deadline: Duration,
}
impl<'a> LazySvelte<'a> {
    pub fn new(pool: &'a RuntimePool) -> Self {
        Self {
            pool,
            made: std::cell::OnceCell::new(),
            stop: None,
            deadline: Duration::from_secs(60),
        }
    }
    #[cfg(test)]
    pub(crate) fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }
    pub fn stopped_by(mut self, stop: &'a std::sync::atomic::AtomicBool) -> Self {
        self.stop = Some(stop);
        self
    }
    /// The compiler, once its realm has had its turn in the heap account:
    /// time spent in line never counts against a compile's deadline.
    fn admitted(&self) -> Result<&SvelteCompiler, String> {
        let compiler = self.get()?;
        let realm = compiler.realm();
        crate::admitted(realm, &|| {
            if self
                .stop
                .is_some_and(|s| s.load(std::sync::atomic::Ordering::Acquire))
            {
                realm.close();
            }
        })
        .map_err(|e| format!("Extensions could not compile: {e}"))?;
        Ok(compiler)
    }
    #[cfg(test)]
    pub(crate) fn started(&self) -> bool {
        self.made.get().is_some()
    }
    fn get(&self) -> Result<&SvelteCompiler, String> {
        self.made
            .get_or_init(|| {
                SvelteCompiler::new(self.pool, 256 * 1024 * 1024, 8 * 1024 * 1024)
                    .map_err(|e| format!("Extensions could not compile: {e}"))
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}
impl Drop for LazySvelte<'_> {
    fn drop(&mut self) {
        if let Some(Ok(compiler)) = self.made.get() {
            compiler.realm().close();
        }
    }
}

struct Sources<'a> {
    /// A v4 surface extension: JSX, and the published `powermove/*` modules.
    surface: bool,
    root: PathBuf,
    svelte: &'a LazySvelte<'a>,
    seen: BTreeMap<PathBuf, String>,
    bytes: usize,
    graph: ModuleGraph,
}
impl Sources<'_> {
    fn resolve(&self, specifier: &str, directory: &Path) -> Result<PathBuf, String> {
        if Path::new(specifier).is_absolute() {
            return Err(format!("Absolute imports are not allowed: {specifier}"));
        }
        if !specifier.starts_with("./") && !specifier.starts_with("../") {
            return Err(format!("Unsupported bare import: {specifier}"));
        }
        let unresolved = normalize(&directory.join(specifier));
        let relative = unresolved
            .strip_prefix(&self.root)
            .map_err(|_| format!("Import escapes extension directory: {specifier}"))?;
        if hidden(relative) {
            return Err(format!(
                "Imports from hidden extension paths are not allowed: {specifier}"
            ));
        }
        if node_modules(relative) {
            return Err(format!("Import escapes extension directory: {specifier}"));
        }
        let text = unresolved.to_string_lossy().into_owned();
        let mut candidates = vec![unresolved.clone()];
        if unresolved.extension().is_some() {
            if text.ends_with(".svelte") {
                candidates.extend([format!("{text}.ts"), format!("{text}.js")].map(Into::into));
            }
        } else {
            candidates.extend(SUFFIXES.map(|s| PathBuf::from(format!("{text}{s}"))));
            candidates.extend(SUFFIXES.map(|s| unresolved.join(format!("index{s}"))));
        }
        for candidate in candidates {
            if !fs::metadata(&candidate).is_ok_and(|m| m.is_file()) {
                continue;
            }
            let canonical = fs::canonicalize(&candidate).map_err(|e| e.to_string())?;
            let relative = canonical
                .strip_prefix(&self.root)
                .map_err(|_| format!("Import escapes extension directory: {specifier}"))?;
            if hidden(relative) {
                return Err(format!(
                    "Imports from hidden extension paths are not allowed: {specifier}"
                ));
            }
            if node_modules(relative) {
                return Err(format!("Import escapes extension directory: {specifier}"));
            }
            return Ok(canonical);
        }
        Err(format!("Could not resolve source import: {specifier}"))
    }
    fn svelte(&self, source: &str, file: &Path, unit: SvelteUnit) -> Result<String, String> {
        let filename = file.to_string_lossy();
        let mut ticket = self
            .svelte
            .admitted()?
            .compile(source, &filename, unit)
            .map_err(|e| e.to_string())?;
        let result = wait_until(&mut ticket, Instant::now() + self.svelte.deadline)
            .ok_or("Svelte compiler timed out")?;
        result.map(|o| o.javascript).map_err(|e| e.to_string())
    }
    fn transform(&self, source: &str, file: &Path) -> Result<String, String> {
        let name = file.to_string_lossy();
        if name.ends_with(".css") {
            return Ok(format!(
                "import {{ add }} from '{STYLES}'; add({});",
                json!(source)
            ));
        }
        if name.ends_with(".svelte") {
            return self.svelte(source, file, SvelteUnit::Component);
        }
        if name.ends_with(".svelte.ts") || name.ends_with(".svelte.js") {
            return self.svelte(source, file, SvelteUnit::Module);
        }
        if name.ends_with(".ts") || name.ends_with(".tsx") {
            // Diagnostics name the file as the author wrote it.
            return strip_typescript(source, &self.module_id(file)).map_err(|e| match e {
                pm_runtime_v8::Error::JavaScript(message) => message,
                other => other.to_string(),
            });
        }
        Ok(source.to_owned())
    }
    fn module_id(&self, file: &Path) -> String {
        file.strip_prefix(&self.root)
            .unwrap_or(file)
            .to_string_lossy()
            .into_owned()
    }
    fn load(&mut self, file: PathBuf) -> Result<String, String> {
        if let Some(id) = self.seen.get(&file) {
            return Ok(id.clone());
        }
        let id = self.module_id(&file);
        self.seen.insert(file.clone(), id.clone());
        if self.seen.len() > manifest::SOURCE_FILES {
            return Err(format!(
                "Extension exceeds source file limit ({})",
                manifest::SOURCE_FILES
            ));
        }
        let size = fs::symlink_metadata(&file)
            .map_err(|e| e.to_string())?
            .len() as usize;
        self.bytes = self.bytes.saturating_add(size);
        if size > manifest::SOURCE_BYTES || self.bytes > manifest::SOURCE_BYTES {
            return Err(format!(
                "Extension exceeds source size limit ({} bytes)",
                manifest::SOURCE_BYTES
            ));
        }
        let source =
            String::from_utf8_lossy(&fs::read(&file).map_err(|e| e.to_string())?).into_owned();
        let code = self.transform(&source, &file)?;
        let directory = file.parent().unwrap_or(&self.root).to_path_buf();
        self.link(&id, code, &directory)?;
        Ok(id)
    }
    fn link(&mut self, id: &str, code: String, directory: &Path) -> Result<(), String> {
        let imports = module_imports(&code).map_err(|e| e.to_string())?;
        self.graph.sources.insert(id.to_owned(), code);
        let mut edges = BTreeMap::new();
        for specifier in imports {
            let target = if specifier == STYLES {
                self.graph
                    .sources
                    .entry(STYLES.into())
                    .or_insert_with(|| STYLE_MODULE.into());
                STYLES.to_owned()
            } else if runtime_import(&specifier, self.surface) {
                format!("runtime:{specifier}")
            } else {
                let file = self.resolve(&specifier, directory)?;
                self.load(file)?
            };
            edges.insert(specifier, target);
        }
        self.graph.edges.insert(id.to_owned(), edges);
        Ok(())
    }
}

fn tree(root: &Path) -> Result<BTreeSet<PathBuf>, String> {
    let mut stack = vec![root.to_path_buf()];
    let mut files = BTreeSet::new();
    while let Some(directory) = stack.pop() {
        for entry in fs::read_dir(&directory).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            let name = entry.file_name();
            if name.to_string_lossy().starts_with('.') || name == "node_modules" {
                continue;
            }
            if kind.is_dir() {
                stack.push(entry.path());
            } else if kind.is_file() {
                files.insert(entry.path());
            }
        }
    }
    Ok(files)
}
/// Cheap identity of a tree for change detection: names, sizes and mtimes.
pub fn fingerprint(root: &Path) -> Result<Vec<(PathBuf, u64, std::time::SystemTime)>, String> {
    tree(root)?
        .into_iter()
        .map(|file| {
            let meta = fs::metadata(&file).map_err(|e| e.to_string())?;
            Ok((
                file,
                meta.len(),
                meta.modified().map_err(|e| e.to_string())?,
            ))
        })
        .collect()
}

/// Compiled graphs of trees that have not changed, by `(directory, entry, api
/// version)`. A rescan whose fingerprint still matches reuses the graph instead
/// of rereading every file for the content digest (the disk cache's key); one
/// whose does not falls through to exactly the compile it always ran. The
/// transforms' identity (COMPILER, the Svelte version, the runtime modules) is
/// a constant of this binary, so a process-local memo needs no key for it; the
/// disk cache remains the cross-launch store keyed by content. Only successful
/// compiles are memoized: an error's reasons (a missing import appearing) must
/// be read again.
static MEMO: std::sync::Mutex<Memo> = std::sync::Mutex::new(Memo {
    entries: BTreeMap::new(),
    bytes: 0,
    seq: 0,
});
/// The most compiled source the memo holds. A window's records already keep
/// every graph in memory; this is one copy more, bounded across windows.
const MEMO_BYTES: usize = 64 * 1024 * 1024;

type MemoKey = (PathBuf, String, u64);
struct Memo {
    entries: BTreeMap<MemoKey, MemoEntry>,
    bytes: usize,
    seq: u64,
}
struct MemoEntry {
    print: Vec<(PathBuf, u64, std::time::SystemTime)>,
    graph: ModuleGraph,
    bytes: usize,
    seq: u64,
    #[cfg(test)]
    hits: usize,
}
fn memo_bytes(graph: &ModuleGraph) -> usize {
    graph.sources.keys().map(String::len).sum::<usize>()
        + graph.sources.values().map(String::len).sum::<usize>()
        + graph
            .edges
            .iter()
            .map(|(id, edges)| {
                id.len()
                    + edges.keys().map(String::len).sum::<usize>()
                    + edges.values().map(String::len).sum::<usize>()
            })
            .sum::<usize>()
}
/// The memoized graph for exactly this tree, nothing read from disk again.
fn memo_lookup(
    root: &Path,
    entry: &str,
    api_version: u64,
    print: &[(PathBuf, u64, std::time::SystemTime)],
) -> Option<ModuleGraph> {
    let mut memo = MEMO.lock().unwrap();
    memo.seq += 1;
    let seq = memo.seq;
    let key = (root.to_path_buf(), entry.to_owned(), api_version);
    let held = memo.entries.get_mut(&key)?;
    if held.print != print {
        return None;
    }
    held.seq = seq;
    #[cfg(test)]
    {
        held.hits += 1;
    }
    Some(held.graph.clone())
}
fn memo_store(
    root: &Path,
    entry: &str,
    api_version: u64,
    print: &[(PathBuf, u64, std::time::SystemTime)],
    graph: &ModuleGraph,
) {
    let bytes = memo_bytes(graph);
    if bytes > MEMO_BYTES {
        return;
    }
    let mut memo = MEMO.lock().unwrap();
    let key = (root.to_path_buf(), entry.to_owned(), api_version);
    if let Some(old) = memo.entries.remove(&key) {
        memo.bytes -= old.bytes;
    }
    // The least recently used go first; a scan touches every extension it
    // compiles, so what it uses stays.
    while memo.bytes + bytes > MEMO_BYTES && !memo.entries.is_empty() {
        let Some(oldest) = memo
            .entries
            .iter()
            .min_by_key(|(_, held)| held.seq)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        if let Some(evicted) = memo.entries.remove(&oldest) {
            memo.bytes -= evicted.bytes;
        }
    }
    memo.seq += 1;
    let seq = memo.seq;
    memo.entries.insert(
        key,
        MemoEntry {
            print: print.to_vec(),
            graph: graph.clone(),
            bytes,
            seq,
            #[cfg(test)]
            hits: 0,
        },
    );
    memo.bytes += bytes;
}
/// Test witness of memoized reuse, per compiled extension: unique directories
/// keep it exact however tests interleave.
#[cfg(test)]
pub(crate) fn memo_hits(root: &Path, entry: &str, api_version: u64) -> usize {
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    MEMO.lock()
        .unwrap()
        .entries
        .get(&(root, entry.to_owned(), api_version))
        .map(|held| held.hits)
        .unwrap_or(0)
}
/// Identity of everything a compile reads: the tree, the transforms and the
/// API surface it targets.
fn digest_tree(root: &Path, surface: bool) -> Result<String, String> {
    let mut hash = Sha256::new();
    hash.update(COMPILER);
    hash.update(pm_runtime_v8::SVELTE_VERSION);
    hash.update(RUNTIME_MODULES);
    hash.update([u8::from(surface)]);
    for file in tree(root)? {
        let name = file.strip_prefix(root).unwrap_or(&file).to_string_lossy();
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(name.as_bytes());
        let bytes = fs::read(&file).map_err(|e| e.to_string())?;
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(&bytes);
    }
    Ok(format!("{:x}", hash.finalize()))
}

/// Compile one extension directory, reusing `cache` when its tree is unchanged.
pub fn compile(
    directory: &Path,
    entry: &str,
    api_version: u64,
    svelte: &LazySvelte,
    cache: Option<&Path>,
) -> Result<ModuleGraph, String> {
    let root = fs::canonicalize(directory).map_err(|e| e.to_string())?;
    let id = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !manifest::safe_entry(entry) {
        return Err("Entry must be a relative .ts, .js, or .mjs source path".into());
    }
    let surface = api_version >= 4;
    // Names, sizes and mtimes only: a no-op rescan never reopens a file.
    let print = fingerprint(&root).ok();
    if let Some(graph) = print
        .as_deref()
        .and_then(|print| memo_lookup(&root, entry, api_version, print))
    {
        return Ok(graph);
    }
    let hash = digest_tree(&root, surface)?;
    let cached = cache.map(|c| c.join(format!("{}-{entry}.json", &hash[..32]).replace('/', "_")));
    if let Some(graph) = cached
        .as_ref()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .and_then(|v| ModuleGraph::from_json(&v))
        .filter(|graph| graph.hash == hash)
    {
        if let Some(print) = print.as_deref() {
            memo_store(&root, entry, api_version, print, &graph);
        }
        return Ok(graph);
    }
    let mut sources = Sources {
        surface,
        root: root.clone(),
        svelte,
        seen: BTreeMap::new(),
        bytes: 0,
        graph: ModuleGraph {
            sources: BTreeMap::new(),
            edges: BTreeMap::new(),
            hash,
        },
    };
    let entry_path = json!(format!("./{entry}"));
    let bundle = if surface {
        format!("export * from {entry_path};")
    } else {
        format!(
            "export {{ default }} from {entry_path}; export * from {entry_path}; export {{ styles as __powermoveStyles, acquire as __powermoveAcquireStyles }} from '{STYLES}';"
        )
    };
    sources
        .link(BUNDLE, bundle, &root)
        .map_err(|e| if id.is_empty() { e } else { truncate(e) })?;
    let total: usize = sources.graph.sources.values().map(String::len).sum();
    if total > manifest::BUNDLE_BYTES {
        return Err(format!(
            "Extension exceeds bundle size limit ({} bytes)",
            manifest::BUNDLE_BYTES
        ));
    }
    if let Some(path) = cached {
        // A lost cache write only costs the next launch a recompile.
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let temporary = path.with_extension("tmp");
        if fs::write(&temporary, sources.graph.to_json().to_string()).is_ok() {
            let _ = fs::rename(&temporary, &path);
        }
    }
    if let Some(print) = print.as_deref() {
        memo_store(&root, entry, api_version, print, &sources.graph);
    }
    Ok(sources.graph)
}
fn truncate(error: String) -> String {
    error.chars().take(manifest::ERROR_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A pool no realm ever starts in: compiling TypeScript is native, and
    /// the Svelte compiler stays lazy unless a `.svelte` file appears.
    fn pool() -> (RuntimePool, pm_kernel::KernelActor) {
        let actor = pm_kernel::KernelActor::spawn(pm_kernel::KernelConfig::default());
        let host = std::sync::Arc::new(crate::recorder::NativeHost::new(
            crate::adapter::KernelAdapter::new(
                actor.handle(),
                "project",
                "scope",
                pm_kernel::Writer {
                    realm: 1,
                    generation: 1,
                },
            ),
            crate::transport::Transport::default(),
            Box::new(crate::NoEvents),
        ));
        (crate::pool("compile-test", host).unwrap(), actor)
    }
    fn write(root: &Path, files: &[(&str, &str)]) {
        fs::create_dir_all(root).unwrap();
        for (name, source) in files {
            fs::write(root.join(name), source).unwrap();
        }
    }
    fn compile_with(pool: &RuntimePool, directory: &Path) -> Result<ModuleGraph, String> {
        compile(directory, "index.ts", 3, &LazySvelte::new(pool), None)
    }
    fn eval_result(pool: &RuntimePool, source: &str) -> pm_runtime_v8::Evaluation {
        let realm = pool.realm(pm_runtime_v8::RealmKind::Compat).unwrap();
        let mut ticket = realm.eval(source).unwrap();
        let result = wait_until(&mut ticket, Instant::now() + Duration::from_secs(10))
            .expect("probe evaluation timed out")
            .unwrap();
        realm.close();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !realm.is_disposed() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
        result
    }
    /// The embedded runtime's bytecode cache crosses compat pools without
    /// crossing their isolates: one pool's compiled script is accepted in the
    /// next pool while each realm still executes in its own isolate.
    #[test]
    fn the_compat_bytecode_cache_is_shared_across_pools() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let source = format!(
            "function sharedCacheProbe{nonce}(x){{return x*7+1}} sharedCacheProbe{nonce}(6)"
        );
        let (first_pool, _first_actor) = pool();
        let first = eval_result(&first_pool, &source);
        assert_eq!(first.value, "43");
        assert_eq!(first.cache_hits, 0, "the first pool compiles the probe");
        let (second_pool, _second_actor) = pool();
        let second = eval_result(&second_pool, &source);
        assert_eq!(second.value, "43");
        assert!(
            second.cache_hits > 0,
            "the second pool accepts the shared cached bytecode"
        );
    }
    /// A no-op rescan: the same tree compiles to the same graph without
    /// rereading a file or recompiling a module — the memo answers it.
    #[test]
    fn an_unchanged_tree_is_memoized_not_reread() {
        let (pool, _actor) = pool();
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("memoized");
        write(
            &directory,
            &[
                (
                    "index.ts",
                    "import { helper } from './helper'; export default function(api: any): void { helper(); }",
                ),
                ("helper.ts", "export function helper(): void {}"),
            ],
        );
        let first = compile_with(&pool, &directory).unwrap();
        assert_eq!(memo_hits(&directory, "index.ts", 3), 0);
        for round in 1..=3 {
            let again = compile_with(&pool, &directory).unwrap();
            assert_eq!(again, first, "the memoized graph is the compile's own");
            assert_eq!(memo_hits(&directory, "index.ts", 3), round);
        }
    }
    /// A rewrite — even one the same length, which only the mtime sees —
    /// falls through to the content digest and compiles again, and the next
    /// no-op rescan reuses that.
    #[test]
    fn a_changed_file_invalidates_the_memo() {
        let (pool, _actor) = pool();
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("edited");
        write(
            &directory,
            &[(
                "index.ts",
                "export const value = 'before'; export default value;",
            )],
        );
        let before = compile_with(&pool, &directory).unwrap();
        assert!(before.sources.values().any(|s| s.contains("before")));
        // A longer rewrite invalidates by size.
        fs::write(
            directory.join("index.ts"),
            "export const value = 'after'; export default value; // and then some",
        )
        .unwrap();
        let after = compile_with(&pool, &directory).unwrap();
        assert_ne!(after.hash, before.hash);
        assert!(after.sources.values().any(|s| s.contains("after")));
        assert_eq!(
            memo_hits(&directory, "index.ts", 3),
            0,
            "no reuse of stale code"
        );
        // A same-length rewrite invalidates by mtime; give the clock a tick
        // past any filesystem timestamp granularity first.
        std::thread::sleep(Duration::from_millis(20));
        fs::write(
            directory.join("index.ts"),
            "export const value = 'AFTER'; export default value; // and then some",
        )
        .unwrap();
        let upper = compile_with(&pool, &directory).unwrap();
        assert_ne!(upper.hash, after.hash);
        assert!(upper.sources.values().any(|s| s.contains("AFTER")));
        assert_eq!(memo_hits(&directory, "index.ts", 3), 0);
        // And the new graph is what a no-op rescan reuses now.
        let again = compile_with(&pool, &directory).unwrap();
        assert_eq!(again, upper);
        assert_eq!(memo_hits(&directory, "index.ts", 3), 1);
    }
    /// What a compile reads keys its memo: the same tree under another entry
    /// or API version is another compile, never the memoized one.
    #[test]
    fn the_memo_key_distinguishes_entry_and_api_version() {
        let (pool, _actor) = pool();
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("keyed");
        write(
            &directory,
            &[
                ("index.ts", "export default function(api: any): void {}"),
                ("other.ts", "export default function(api: any): void {}"),
            ],
        );
        compile_with(&pool, &directory).unwrap();
        for round in 1..=2 {
            compile_with(&pool, &directory).unwrap();
            assert_eq!(memo_hits(&directory, "index.ts", 3), round);
        }
        compile(&directory, "index.ts", 1, &LazySvelte::new(&pool), None).unwrap();
        compile(&directory, "other.ts", 3, &LazySvelte::new(&pool), None).unwrap();
        assert_eq!(memo_hits(&directory, "index.ts", 3), 2, "neither reused it");
        // Their own entries memoize independently.
        compile(&directory, "index.ts", 1, &LazySvelte::new(&pool), None).unwrap();
        assert_eq!(memo_hits(&directory, "index.ts", 1), 1);
    }
    /// Errors are not memoized: a build error's tree, fixed and broken again,
    /// is read as it stands every time.
    #[test]
    fn a_failed_compile_is_never_memoized() {
        let (pool, _actor) = pool();
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("broken");
        write(
            &directory,
            &[("index.ts", "import './missing'; export default 1;")],
        );
        assert!(compile_with(&pool, &directory).is_err());
        fs::write(directory.join("missing.ts"), "export default 0;").unwrap();
        assert!(compile_with(&pool, &directory).is_ok());
        assert_eq!(memo_hits(&directory, "index.ts", 3), 0);
        fs::remove_file(directory.join("missing.ts")).unwrap();
        assert!(compile_with(&pool, &directory).is_err());
        write(&directory, &[("missing.ts", "export default 0;")]);
        assert!(compile_with(&pool, &directory).is_ok());
        assert_eq!(
            memo_hits(&directory, "index.ts", 3),
            0,
            "the failure was not replayed"
        );
    }
}
