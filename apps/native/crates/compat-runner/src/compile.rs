//! The frozen compiler's source boundary, without esbuild or Node. Each file is
//! transformed on its own; V8 then links the graph with real ES module semantics,
//! so nothing here reimplements scope hoisting. Source text never executes here.
use crate::manifest;
use pm_ext_history::origin::{Origin, Refused, Runs};
use pm_runtime_v8::{
    RuntimePool, SvelteCompiler, SvelteUnit, module_links, strip_typescript, wait_until,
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
    pub has_panel: bool,
    /// How it may run ([`Origin::may_run`]).
    runs: Runs,
}
impl ModuleGraph {
    /// Whatever starts it goes by `confined`, and starts nothing without it.
    pub fn to_json(&self) -> Value {
        let mut graph = self.kept();
        graph["confined"] = json!(self.runs != Runs::Freely);
        graph
    }
    pub fn runs(&self) -> Runs {
        self.runs
    }
    /// The person allowed this Store release full access: the kernel's grant
    /// for exactly these files, and never for unaccepted ones.
    pub(crate) fn allow_full_access(
        &mut self,
        kernel: &dyn crate::store_kernel::StoreAuthority,
        found: &crate::discovery::Discovered,
    ) -> bool {
        let allowed = self.runs == Runs::AsStore && crate::store_install::full_access(kernel, found);
        if allowed {
            self.runs = Runs::Freely;
        }
        allowed
    }
    /// What the cache keeps: the same files can be another's to trust.
    fn kept(&self) -> Value {
        json!({"sources":self.sources,"edges":self.edges,"hash":self.hash,"hasPanel":self.has_panel})
    }
    fn from_json(value: &Value, runs: Runs) -> Option<Self> {
        Some(Self {
            runs,
            sources: serde_json::from_value(value["sources"].clone()).ok()?,
            edges: serde_json::from_value(value["edges"].clone()).ok()?,
            hash: value["hash"].as_str()?.to_owned(),
            has_panel: value["hasPanel"].as_bool()?,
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
    files: &'a Snapshot,
    /// A v4 surface extension: JSX, and the published `powermove/*` modules.
    surface: bool,
    root: PathBuf,
    svelte: &'a LazySvelte<'a>,
    seen: BTreeMap<PathBuf, String>,
    bytes: usize,
    graph: ModuleGraph,
    panel_exports: BTreeSet<String>,
    star_exports: BTreeMap<String, Vec<String>>,
    /// Set by a failure the files did not cause (a busy or closing compiler,
    /// a file that could not be read): the same tree may compile next time.
    retry: std::cell::Cell<bool>,
}
impl Sources<'_> {
    /// Only an error about the source itself is the tree's own.
    fn note(&self, error: &pm_runtime_v8::Error) {
        if !matches!(error, pm_runtime_v8::Error::JavaScript(_)) {
            self.retry.set(true);
        }
    }
    // Only the entry namespace can expose a panel. An imported helper may
    // have its own view without re-exporting it. Follow export * cycles once.
    fn exports_panel(&self) -> bool {
        let mut pending = vec![BUNDLE];
        let mut seen = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if !seen.insert(id) {
                continue;
            }
            if self.panel_exports.contains(id) {
                return true;
            }
            for specifier in self.star_exports.get(id).into_iter().flatten() {
                pending.push(&self.graph.edges[id][specifier]);
            }
        }
        false
    }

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
            let canonical = fs::canonicalize(&candidate)
                .inspect_err(|_| self.retry.set(true))
                .map_err(|e| e.to_string())?;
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
            .admitted()
            .inspect_err(|_| self.retry.set(true))?
            .compile(source, &filename, unit)
            .inspect_err(|e| self.note(e))
            .map_err(|e| e.to_string())?;
        let result = wait_until(&mut ticket, Instant::now() + self.svelte.deadline)
            .ok_or("Svelte compiler timed out")
            .inspect_err(|_| self.retry.set(true))?;
        result
            .map(|o| o.javascript)
            .inspect_err(|e| self.note(e))
            .map_err(|e| e.to_string())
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
            return strip_typescript(source, &self.module_id(file))
                .inspect_err(|e| self.note(e))
                .map_err(|e| match e {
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
        // Only what was read and answered for, whatever is there by now.
        let read = self.files.0.get(Path::new(&id)).ok_or_else(|| {
            self.retry.set(true);
            Refused::Changed.to_string()
        })?;
        let size = read.size as usize;
        self.bytes = self.bytes.saturating_add(size);
        if size > manifest::SOURCE_BYTES || self.bytes > manifest::SOURCE_BYTES {
            return Err(format!(
                "Extension exceeds source size limit ({} bytes)",
                manifest::SOURCE_BYTES
            ));
        }
        let source = String::from_utf8_lossy(&read.source).into_owned();
        let code = self.transform(&source, &file)?;
        let directory = file.parent().unwrap_or(&self.root).to_path_buf();
        self.link(&id, code, &directory)?;
        Ok(id)
    }
    fn link(&mut self, id: &str, code: String, directory: &Path) -> Result<(), String> {
        let links = module_links(&code)
            .inspect_err(|e| self.note(e))
            .map_err(|e| e.to_string())?;
        if self.surface {
            if links.exports.iter().any(|name| matches!(name.as_str(), "view" | "mount")) {
                self.panel_exports.insert(id.to_owned());
            }
            self.star_exports.insert(id.to_owned(), links.star_exports);
        }
        self.graph.sources.insert(id.to_owned(), code);
        let mut edges = BTreeMap::new();
        for specifier in links.imports {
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
            let named = name.to_string_lossy();
            if named.starts_with('.') || pm_ext_history::ignored(&named) {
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
/// An extension's files as they were read, once: what is hashed, answered for
/// and compiled is these bytes, though a pull or an edit writes others into
/// the folder meanwhile.
struct Snapshot(BTreeMap<PathBuf, Read>);
struct Read {
    size: u64,
    /// Empty for one too large to be source.
    source: Vec<u8>,
}
impl Snapshot {
    /// The files and the identity of everything a compile reads: the tree,
    /// the transforms and the API surface it targets.
    fn read(root: &Path, surface: bool) -> Result<(Self, String), String> {
        let mut hash = Sha256::new();
        hash.update(COMPILER);
        hash.update(pm_runtime_v8::SVELTE_VERSION);
        hash.update(RUNTIME_MODULES);
        hash.update([u8::from(surface)]);
        let mut files = BTreeMap::new();
        for file in tree(root)? {
            let path = file.strip_prefix(root).unwrap_or(&file).to_path_buf();
            let name = path.to_string_lossy();
            hash.update((name.len() as u64).to_be_bytes());
            hash.update(name.as_bytes());
            let mut source = fs::read(&file).map_err(|e| e.to_string())?;
            let size = source.len() as u64;
            hash.update(size.to_be_bytes());
            hash.update(&source);
            if source.len() > manifest::SOURCE_BYTES {
                source = vec![];
            }
            files.insert(path, Read { size, source });
        }
        Ok((Self(files), format!("{:x}", hash.finalize())))
    }
    /// Every file any of the graph can come from.
    fn sources(&self) -> impl Iterator<Item = (&str, &[u8])> {
        let small = self.0.iter().filter(|(_, read)| read.size <= manifest::SOURCE_BYTES as u64);
        small.filter_map(|(path, read)| Some((path.to_str()?, &read.source[..])))
    }
}

/// Compile one extension directory, reusing `cache` when its tree is unchanged:
/// the graph it compiled to, or the error it failed with. A tree that cannot
/// compile is not compiled again until it changes. `origin` was taken before
/// anything else was read of it, and says how what comes of it may run.
pub fn compile(
    origin: &Origin,
    entry: &str,
    api_version: u64,
    svelte: &LazySvelte,
    cache: Option<&Path>,
) -> Result<ModuleGraph, String> {
    let root = fs::canonicalize(origin.files()).map_err(|e| e.to_string())?;
    let id = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !manifest::safe_entry(entry) {
        return Err("Entry must be a relative .ts, .js, or .mjs source path".into());
    }
    let surface = api_version >= 4;
    let (files, hash) = Snapshot::read(&root, surface)?;
    let runs = origin.may_run(files.sources()).map_err(|refused| refused.to_string())?;
    let cached = cache.map(|c| c.join(format!("{}-{entry}.json", &hash[..32]).replace('/', "_")));
    if let Some(graph) = cached
        .as_ref()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| serde_json::from_slice(&b).ok())
        .and_then(|v| ModuleGraph::from_json(&v, runs))
        .filter(|graph| graph.hash == hash)
    {
        return Ok(graph);
    }
    let failed = cached.as_ref().map(|path| path.with_extension("failed"));
    if let Some(error) = failed
        .as_ref()
        .and_then(|path| fs::read_to_string(path).ok())
    {
        return Err(error);
    }
    let mut sources = Sources {
        files: &files,
        surface,
        root: root.clone(),
        svelte,
        seen: BTreeMap::new(),
        bytes: 0,
        panel_exports: BTreeSet::new(),
        star_exports: BTreeMap::new(),
        retry: Default::default(),
        graph: ModuleGraph {
            has_panel: false,
            sources: BTreeMap::new(),
            edges: BTreeMap::new(),
            hash,
            runs,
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
    let linked = sources
        .link(BUNDLE, bundle, &root)
        .map_err(|e| if id.is_empty() { e } else { truncate(e) })
        .and_then(|()| {
            let total: usize = sources.graph.sources.values().map(String::len).sum();
            match total > manifest::BUNDLE_BYTES {
                true => Err(format!(
                    "Extension exceeds bundle size limit ({} bytes)",
                    manifest::BUNDLE_BYTES
                )),
                false => Ok(()),
            }
        });
    if linked.is_ok() {
        sources.graph.has_panel = surface && sources.exports_panel();
    }
    let kept = match &linked {
        Ok(()) => cached.map(|path| (path, sources.graph.kept().to_string())),
        Err(_) if sources.retry.get() => None,
        Err(error) => failed.map(|path| (path, error.clone())),
    };
    if let Some((path, text)) = kept {
        // A lost cache write only costs the next launch a recompile.
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let temporary = path.with_extension("tmp");
        if fs::write(&temporary, text).is_ok() {
            let _ = fs::rename(&temporary, &path);
        }
    }
    linked.map(|()| sources.graph)
}
fn truncate(error: String) -> String {
    error.chars().take(manifest::ERROR_CHARS).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(cache: &Path) -> Vec<PathBuf> {
        fs::read_dir(cache)
            .into_iter()
            .flatten()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|e| e == "failed"))
            .collect()
    }

    /// A tree that cannot compile is refused once. The next attempt reads the
    /// kept error and compiles nothing; changed files are a new tree.
    #[test]
    fn a_failed_compile_is_kept_until_the_tree_changes() {
        let runner = crate::CompatRunner::new(&crate::initial()).unwrap();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let directory = root.path().join("deep");
        fs::create_dir_all(&directory).unwrap();
        let entry = directory.join("index.ts");
        let deep = format!(
            "export default {}1{};",
            "(".repeat(100_000),
            ")".repeat(100_000)
        );
        fs::write(&entry, deep).unwrap();
        let compiled = || {
            let svelte = LazySvelte::new(&runner._pool);
            compile(&Origin::of(&directory), "index.ts", 3, &svelte, Some(&cache))
        };
        let refused = compiled().unwrap_err();
        assert!(refused.contains("nested more than"), "{refused}");
        let record = kept(&cache);
        assert_eq!(record.len(), 1);
        fs::write(&record[0], "kept").unwrap();
        assert_eq!(compiled().unwrap_err(), "kept");
        fs::write(&entry, "export default function(_api: any): void {}").unwrap();
        compiled().unwrap();
    }

    /// Files that come in while an extension is being started (a pull) are
    /// never taken for the ones that were accepted, now or from the cache.
    #[test]
    fn what_is_compiled_is_what_was_answered_for() {
        use pm_ext_history::registry::{Registry, tree_of};
        const ID: &str = "ext_00000000-0000-4000-8000-000000000001";
        let runner = crate::CompatRunner::new(&crate::initial()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let (profile, cache) = (dir.path(), dir.path().join("cache"));
        let change = |f: &dyn Fn(&mut Registry) -> pm_ext_history::Result<PathBuf>| {
            let held = pm_ext_history::Lock::take(profile).unwrap();
            Registry::change(profile, &held, f).unwrap()
        };
        let arrive = |who: &str| {
            let copy = change(&|r| r.put_copy("p1", ID, "glow", None));
            fs::create_dir_all(&copy).unwrap();
            fs::write(copy.join("index.ts"), format!("export const who = '{who}';")).unwrap();
            copy
        };
        let accept = |copy: &Path| {
            let tree = tree_of(&pm_ext_history::read_folder(copy).unwrap()).unwrap();
            change(&|r| r.trust_copy("p1", ID, tree).map(|_| copy.to_owned()));
        };
        let compiled = |origin: &Origin| {
            let svelte = LazySvelte::new(&runner._pool);
            compile(origin, "index.ts", 3, &svelte, Some(&cache))
        };
        let copy = arrive("member");
        accept(&copy);
        let asked = Origin::of(&copy);
        assert_eq!(compiled(&asked).unwrap().runs(), Runs::Freely);
        arrive("guest");
        assert_eq!(compiled(&asked).unwrap_err(), Refused::Changed.to_string());
        let guests = compiled(&Origin::of(&copy)).unwrap();
        assert_eq!(guests.runs(), Runs::Unaccepted);
        assert_eq!(guests.to_json()["confined"], true);
        arrive("member");
        accept(&copy);
        let member = compiled(&Origin::of(&copy)).unwrap();
        assert_eq!(member.runs(), Runs::Freely);
        assert!(member.sources["index.ts"].contains("member"));
    }
    /// The bytes that were hashed are the ones compiled, whatever is in the
    /// folder by then.
    #[test]
    fn a_file_is_read_once() {
        let runner = crate::CompatRunner::new(&crate::initial()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("index.ts"), "import './b';").unwrap();
        fs::write(dir.path().join("b.ts"), "export const who = 'first';").unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let (files, hash) = Snapshot::read(&root, false).unwrap();
        fs::write(dir.path().join("b.ts"), "export const who = 'second';").unwrap();
        fs::write(dir.path().join("c.ts"), "export const who = 'third';").unwrap();
        let svelte = LazySvelte::new(&runner._pool);
        let graph = ModuleGraph {
            sources: BTreeMap::new(),
            edges: BTreeMap::new(),
            hash,
            has_panel: false,
            runs: Runs::Freely,
        };
        let mut sources = Sources {
            files: &files,
            surface: false,
            root: root.clone(),
            svelte: &svelte,
            seen: BTreeMap::new(),
            bytes: 0,
            panel_exports: BTreeSet::new(),
            star_exports: BTreeMap::new(),
            retry: Default::default(),
            graph,
        };
        sources.load(root.join("index.ts")).unwrap();
        assert!(sources.graph.sources["b.ts"].contains("first"));
        assert_eq!(sources.load(root.join("c.ts")).unwrap_err(), Refused::Changed.to_string());
        assert!(sources.retry.get(), "the next look may find it");
    }

    /// A failure the files did not cause is not kept: the same tree compiles
    /// when the compiler has time for it.
    #[test]
    fn a_compiler_out_of_time_is_tried_again() {
        let runner = crate::CompatRunner::new(&crate::initial()).unwrap();
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join("cache");
        let directory = root.path().join("panel");
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("index.ts"),
            "import Panel from './Panel.svelte'; export default function(api: any){api.panels.register({id:'p',title:'P',component:Panel})}",
        )
        .unwrap();
        fs::write(directory.join("Panel.svelte"), "<p>panel</p>").unwrap();
        let compiled = |deadline: Duration| {
            let svelte = LazySvelte::new(&runner._pool).with_deadline(deadline);
            compile(&Origin::of(&directory), "index.ts", 3, &svelte, Some(&cache))
        };
        assert_eq!(
            compiled(Duration::ZERO).unwrap_err(),
            "Svelte compiler timed out"
        );
        assert!(kept(&cache).is_empty());
        compiled(Duration::from_secs(60)).unwrap();
    }
}
